# ruff: noqa: INP001
"""Compare administrative name updates with the existing Django routes."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING
from urllib.parse import urlencode

from check_api_key_write import cache_environment as key_cache_environment
from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from pathlib import Path

    from zerver.models import UserProfile

CONFIG = "ZULIP_RUST_USER_NAME_CACHE_MANIFEST"
MAP = "user-name-write-map.conf"
ROUTES = ("peer-profile-routes.conf", "peer-email-routes.conf")
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
OK = {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}


def name_environment(stage: Path) -> dict[str, str]:
    return {CONFIG: next(iter(key_cache_environment(stage).values()))}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.actions.users import change_user_is_active
    from zerver.lib.cache import cache_get, user_profile_by_id_cache_key
    from zerver.lib.create_user import create_user
    from zerver.lib.users import get_user_ids_who_can_access_user
    from zerver.models import RealmAuditLog, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.users import get_user_profile_by_id

    realm = admin.user.realm
    client = get_client("website")
    original = admin.user.full_name
    original_visibility = admin.user.email_address_visibility
    unique = realm.require_unique_names
    users: list[UserProfile] = []
    audits: list[int] = []
    errors: list[dict[str, object]] = []
    charges = dict.fromkeys(counters, 0)

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("PATCH", admin.host, FORM, f"/api/v1/users/{admin.id}")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        target: UserProfile,
        upstream: str,
        name: str,
        *,
        actor: Actor = admin,
        web: bool = False,
        email: bool = False,
        status: int = 200,
    ) -> float:
        base = "/json" if web else "/api/v1"
        key = target.delivery_email.upper() if email else target.id
        route = f"{base}/users/{key}?client=website&extra=1"
        headers = actor.web if web else actor.basic
        counter = counters[actor.id]
        before = counter.sample()
        cached = get_user_profile_by_id(target.id)
        previous_name = cached.full_name
        cache_key = user_profile_by_id_cache_key(target.id)
        assert cache_get(cache_key) is not None
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "PATCH",
            actor.host,
            {**headers, **FORM},
            route,
            body=urlencode({"full_name": name}),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1], route)
        body = json.loads(response[1])
        counter.record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query=f"update_user_by_{'email' if email else 'id'}_api",
            since=since,
            label=route,
        )
        if status != 200:
            errors.append(body)
            events.assert_empty()
            return elapsed
        assert body == OK
        if not name.strip() or previous_name == name.strip():
            events.assert_empty()
            return elapsed
        assert cache_get(cache_key) is None
        target.refresh_from_db()
        assert target.full_name == name.strip()
        audit = RealmAuditLog.objects.filter(
            realm=realm, modified_user=target, event_type=AuditLogEventType.USER_FULL_NAME_CHANGED
        ).latest("id")
        audits.append(audit.id)
        assert audit.acting_user_id == actor.id
        assert audit.extra_data == {"1": previous_name, "2": target.full_name}
        notice = events.next()
        assert set(notice["users"]) == set(get_user_ids_who_can_access_user(target))
        assert notice["event"] == {
            "type": "realm_user",
            "op": "update",
            "person": {"user_id": target.id, "full_name": target.full_name},
        }
        events.count += 1
        events.assert_empty()
        return elapsed

    try:
        realm.require_unique_names = False
        realm.save(update_fields=["require_unique_names"])
        bot = create_user(
            email="stage-three-name-bot@example.invalid",
            password=None,
            realm=realm,
            full_name="Stage three name bot",
            bot_type=UserProfile.DEFAULT_BOT,
            bot_owner=member.user,
        )
        inactive = create_user(
            email="stage-three-inactive-name@example.invalid",
            password=None,
            realm=realm,
            full_name="Inactive person",
        )
        users.extend([bot, inactive])
        change_user_is_active(inactive, False)
        admin.user.email_address_visibility = UserProfile.EMAIL_ADDRESS_VISIBILITY_EVERYONE
        admin.user.save(update_fields=["email_address_visibility"])

        def replay(upstream: str, fallback: str) -> float:
            request(admin.user, fallback, "Forbidden name", actor=member, status=400)
            samples = [request(admin.user, upstream, " Stage Three Example ")]
            samples.append(request(admin.user, upstream, "Stage Three Email", email=True, web=True))
            samples.append(request(bot, upstream, "Stage Three Renamed Bot", actor=member))
            request(bot, upstream, "Stage Three Renamed Bot", actor=member, web=True)
            samples.append(request(inactive, upstream, "Stage Three Inactive", web=True))
            request(admin.user, fallback, "Stage Three Invalid @", status=400)
            request(admin.user, upstream, "Stage Three Café", email=True)
            bot.full_name = "Stage three name bot"
            bot.save(update_fields=["full_name"])
            inactive.full_name = "Inactive person"
            inactive.save(update_fields=["full_name"])
            return median(samples[1:])

        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, errors = errors, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes(ROUTES, port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert errors == reference
        for route in ROUTES:
            proxy.disable_route(route)
        ready()
        request(admin.user, proxy.django_address, "Stage Three Rollback", web=True)
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} user name TLS requests, {activity.count} quota charges and activities, {events.count} ordered realm events and audits"
        )
        print(f"Median user name update: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        RealmAuditLog.objects.filter(id__in=audits).delete()
        admin.user.full_name = original
        admin.user.email_address_visibility = original_visibility
        admin.user.save(update_fields=["full_name", "email_address_visibility"])
        UserProfile.objects.filter(id__in=[user.id for user in users]).delete()
        realm.require_unique_names = unique
        realm.save(update_fields=["require_unique_names"])

# ruff: noqa: INP001
"""Compare own avatar resets, profile cache refresh and viewer events."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time

from check_api_key_write import cache_environment as key_cache_environment
from check_bot_reads import avatar_settings
from check_draft_workflow import Actor, Events
from django.conf import settings
from django.contrib.staticfiles.storage import staticfiles_storage
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_AVATAR_RESET_CACHE_MANIFEST"
MAP = "avatar-reset-map.conf"
ROUTES = "avatar-reset-routes.conf"
API = "/api/v1/users/me/avatar"
WEB = "/json/users/me/avatar"


def avatar_reset_environment(stage: Path) -> dict[str, str]:
    directory = stage / "avatar-reset-profile"
    avatar_settings(directory)
    manifest = directory / "staticfiles.json"
    static_path = staticfiles_storage.url("images/default-avatar.png").removeprefix(
        settings.STATIC_URL
    )
    manifest.write_text(
        json.dumps({"version": "1.1", "paths": {"images/default-avatar.png": static_path}})
    )
    return {
        CONFIG: next(iter(key_cache_environment(stage).values())),
        "ZULIP_RUST_OWN_PROFILE_PILOT_DIR": str(directory),
        "ZULIP_RUST_AVATAR_CHANGES_DISABLED": "1" if settings.AVATAR_CHANGES_DISABLED else "0",
    }


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.avatar import avatar_url
    from zerver.lib.cache import cache_get, user_profile_by_id_cache_key
    from zerver.lib.users import get_user_ids_who_can_access_user
    from zerver.models import RealmAuditLog, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.users import get_user_profile_by_id

    realm = admin.user.realm
    client = get_client("website")
    old_default = realm.default_avatar_source
    old_disabled = realm.avatar_changes_disabled
    original = {
        actor.id: (actor.user.avatar_source, actor.user.avatar_version) for actor in (admin, member)
    }
    charges = dict.fromkeys(counters, 0)
    audits: list[int] = []
    errors: list[dict[str, object]] = []

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("DELETE", member.host, {}, API)[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(upstream: str, actor: Actor, *, web: bool = False, status: int = 200) -> float:
        alias = WEB if web else API
        headers = actor.web if web else actor.basic
        route = f"{alias}?client=website&extra=1"
        counter = counters[actor.id]
        before = counter.sample()
        user = get_user_profile_by_id(actor.id)
        version = user.avatar_version
        old_source = user.avatar_source
        key = user_profile_by_id_cache_key(actor.id)
        assert cache_get(key) is not None
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe("DELETE", actor.host, headers, route)
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1], route)
        reply = json.loads(response[1])
        counter.record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="delete_avatar_backend",
            since=since,
            label=route,
        )
        if status != 200:
            errors.append(reply)
            events.assert_empty()
            return elapsed
        changed = old_source == UserProfile.AVATAR_FROM_USER
        if changed:
            assert cache_get(key) is None
        actor.user.refresh_from_db()
        url = avatar_url(actor.user)
        assert actor.user.avatar_version == version + int(changed)
        assert reply == {"result": "success", "msg": "", "avatar_url": url}
        if changed:
            assert actor.user.avatar_source == UserProfile.AVATAR_FROM_GRAVATAR
            audit = RealmAuditLog.objects.filter(
                realm=realm,
                modified_user=actor.user,
                event_type=AuditLogEventType.USER_AVATAR_SOURCE_CHANGED,
            ).latest("id")
            audits.append(audit.id)
            assert audit.acting_user_id == actor.id
            assert audit.extra_data == {"avatar_source": actor.user.avatar_source}
            notice = events.next()
            assert set(notice["users"]) == set(get_user_ids_who_can_access_user(actor.user))
            assert notice["event"] == {
                "type": "realm_user",
                "op": "update",
                "person": {
                    "user_id": actor.id,
                    "avatar_source": actor.user.avatar_source,
                    "avatar_version": actor.user.avatar_version,
                    "avatar_url": url,
                    "avatar_url_medium": avatar_url(actor.user, medium=True),
                },
            }
            events.count += 1
        events.assert_empty()
        return elapsed

    def seed(actor: Actor) -> None:
        actor.user.avatar_source = UserProfile.AVATAR_FROM_USER
        actor.user.save(update_fields=["avatar_source"])

    def replay(upstream: str, fallback: str) -> float:
        seed(admin)
        seed(member)
        realm.avatar_changes_disabled = True
        realm.save(update_fields=["avatar_changes_disabled"])
        request(fallback, member, status=400)
        samples = [request(upstream, admin, web=True)]
        realm.avatar_changes_disabled = False
        realm.save(update_fields=["avatar_changes_disabled"])
        samples.append(request(upstream, member))
        samples.append(request(upstream, member, web=True))
        for _ in range(3):
            seed(member)
            samples.append(request(upstream, member))
        return median(samples[1:])

    try:
        realm.default_avatar_source = UserProfile.AVATAR_FROM_GRAVATAR
        realm.save(update_fields=["default_avatar_source"])
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, errors = errors, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert errors == reference
        proxy.disable_route(ROUTES)
        ready()
        seed(member)
        request(proxy.django_address, member, web=True)
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} own avatar reset TLS requests, {activity.count} quota charges and activities, {events.count} ordered profile events and audits"
        )
        print(f"Median own avatar reset: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        RealmAuditLog.objects.filter(id__in=audits).delete()
        for actor in (admin, member):
            actor.user.avatar_source, actor.user.avatar_version = original[actor.id]
            actor.user.save(update_fields=["avatar_source", "avatar_version"])
        realm.default_avatar_source = old_default
        realm.avatar_changes_disabled = old_disabled
        realm.save(update_fields=["default_avatar_source", "avatar_changes_disabled"])

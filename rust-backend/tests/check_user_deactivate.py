# ruff: noqa: INP001
"""Replay deactivation of synthetic accounts behind the private TLS proxy."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time

from check_api_key_write import cache_environment as key_cache_environment
from check_draft_workflow import Actor, Events
from check_draft_workflow import actor as account_session
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateQuota, PrivateReadProxy, wait_until
from read_quota_fixture import LIMIT, WINDOW, QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_USER_DEACTIVATE_CACHE_MANIFEST"
MAP = "user-deactivate-map.conf"
ROUTES = (
    "peer-profile-routes.conf",
    "own-profile-routes.conf",
    "bot-settings-write-routes.conf",
    "user-deactivate-routes.conf",
)
FORM = {"Content-Type": "application/x-www-form-urlencoded"}


def deactivate_environment(stage: Path) -> dict[str, str]:
    return {
        CONFIG: next(iter(key_cache_environment(stage).values())),
        "ZULIP_RUST_USER_DEACTIVATE_SESSION_CACHE_PREFIX": (
            ""
            if settings.SESSION_ENGINE == "django.contrib.sessions.backends.db"
            else "django.contrib.sessions.cached_db"
        ),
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
    from django.contrib.sessions.models import Session
    from django.utils.timezone import now

    from confirmation.models import Confirmation, create_confirmation_object
    from zerver.actions.users import change_user_is_active
    from zerver.lib.cache import cache_get, user_profile_by_id_cache_key
    from zerver.lib.create_user import create_user
    from zerver.lib.sessions import session_engine
    from zerver.lib.streams import create_stream_if_needed
    from zerver.lib.user_counts import realm_user_count_by_role
    from zerver.lib.user_groups import get_system_user_group_by_name
    from zerver.models import (
        MultiuseInvite,
        PreregistrationUser,
        RealmAuditLog,
        Recipient,
        ScheduledEmail,
        Subscription,
        UserProfile,
    )
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.users import (
        active_non_guest_user_ids,
        active_user_ids,
        get_user_profile_by_id,
    )

    realm = admin.user.realm
    client = get_client("website")
    original_visibility = realm.can_access_all_users_group_id
    realm.can_access_all_users_group = get_system_user_group_by_name(
        SystemGroups.EVERYONE, realm.id
    )
    realm.save(update_fields=["can_access_all_users_group"])
    human = create_user(
        email="stage-three-deactivate@example.invalid",
        password=None,
        realm=realm,
        full_name="Stage Three Deactivate",
    )
    bot = create_user(
        email="stage-three-deactivate-bot@example.invalid",
        password=None,
        realm=realm,
        full_name="Stage Three Deactivate Bot",
        bot_type=UserProfile.DEFAULT_BOT,
        bot_owner=member.user,
    )
    channel, created = create_stream_if_needed(realm, "Stage Three Deactivate Public")
    assert created
    recipient = channel.recipient_id
    subscription = Subscription.objects.create(
        user_profile=human,
        recipient_id=recipient,
        is_user_active=True,
    )
    channel.subscriber_count = 1
    channel.save(update_fields=["subscriber_count"])
    errors: list[dict[str, object]] = []
    counters[human.id] = QuotaCounter(
        counters[admin.id].client, PrivateQuota(0, WINDOW, LIMIT), human.id
    )
    charges = dict.fromkeys(counters, 0)
    audits: list[int] = []
    issued: list[int] = []
    links: list[int] = []
    mail: list[int] = []
    session_keys: list[str] = []

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("DELETE", admin.host, FORM, f"/api/v1/users/{human.id}")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        *,
        actor: Actor = admin,
        target: UserProfile = human,
        web: bool = False,
        status: int = 200,
    ) -> float:
        base = "/json" if web else "/api/v1"
        path = "bots" if target.is_bot else "users"
        own = actor.id == target.id
        identifier = "me" if own else target.id
        route = f"{base}/{path}/{identifier}?client=website"
        counter = counters[actor.id]
        headers = actor.web if web else actor.basic
        before = counter.sample()
        key = user_profile_by_id_cache_key(target.id)
        assert get_user_profile_by_id(target.id).is_active
        assert cache_get(key) is not None
        if status == 200:
            session = session_engine.SessionStore()
            session["_auth_user_id"] = str(target.id)
            session.create()
            assert session.session_key is not None
            session_keys.append(session.session_key)
            invite = PreregistrationUser.objects.create(
                referred_by=target,
                realm=realm,
                email=f"deactivate-{target.id}@example.invalid",
            )
            issued.append(invite.id)
            token = create_confirmation_object(invite, Confirmation.INVITATION)
            multiuse = MultiuseInvite.objects.create(referred_by=target, realm=realm)
            links.append(multiuse.id)
            link_token = create_confirmation_object(multiuse, Confirmation.MULTIUSE_INVITE)
            task = ScheduledEmail.objects.create(
                scheduled_timestamp=now(),
                data="{}",
                realm=realm,
                type=ScheduledEmail.DIGEST,
            )
            mail.append(task.id)
            task.users.add(target)
            shared = ScheduledEmail.objects.create(
                scheduled_timestamp=now(),
                data="{}",
                realm=realm,
                type=ScheduledEmail.WELCOME,
            )
            mail.append(shared.id)
            shared.users.add(target, member.user)
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe("DELETE", actor.host, {**headers, **FORM}, route)
        elapsed = (perf_counter() - start) * 1000
        body = json.loads(response[1])
        assert (response[0], peer) == (status, upstream), (response[0], peer, body, route)
        counter.record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query=(
                "deactivate_user_own_backend"
                if own
                else "deactivate_bot_backend"
                if target.is_bot
                else "deactivate_user_backend"
            ),
            since=since,
            label=route,
        )
        if status != 200:
            errors.append(body)
            events.assert_empty()
            return elapsed
        assert body == {"result": "success", "msg": ""}
        assert cache_get(key) is None
        target.refresh_from_db()
        assert not target.is_active
        assert not Session.objects.filter(session_key=session.session_key).exists()
        assert not ScheduledEmail.objects.filter(id=task.id).exists()
        assert list(shared.users.values_list("id", flat=True)) == [member.id]
        for confirmation in (token, link_token):
            confirmation.refresh_from_db()
            assert confirmation.expiry_date is not None and confirmation.expiry_date <= now()
        audit = RealmAuditLog.objects.filter(
            realm=realm,
            modified_user=target,
            event_type=AuditLogEventType.USER_DEACTIVATED,
        ).latest("id")
        assert audit.acting_user_id == actor.id
        assert audit.extra_data == {RealmAuditLog.ROLE_COUNT: realm_user_count_by_role(realm)}
        audits.append(audit.id)
        viewer_ids = set(active_user_ids(realm.id))
        audience = {user.id for user in realm.get_admin_users_and_bots()}
        expected = [(audience, {"type": "invites_changed"})]
        if not target.is_bot:
            channel.refresh_from_db()
            subscription.refresh_from_db()
            assert not subscription.is_user_active and channel.subscriber_count == 0
            expected.append(
                (
                    set(active_non_guest_user_ids(realm.id)),
                    {
                        "type": "subscription",
                        "op": "peer_remove",
                        "user_ids": [target.id],
                        "stream_ids": [channel.id],
                    },
                )
            )
        expected.append(
            (
                viewer_ids,
                {
                    "type": "realm_user",
                    "op": "update",
                    "person": {"user_id": target.id, "is_active": False},
                },
            )
        )
        for recipients, payload in expected:
            event = events.next()
            assert set(event["users"]) == recipients
            assert event["event"] == payload, (event["event"], payload)
            events.count += 1
        events.assert_empty()
        change_user_is_active(target, True)
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        request(fallback, actor=member, status=400)
        with account_session(human) as current:
            request(upstream, actor=current, web=True)
        return median(
            [
                request(upstream),
                request(upstream, web=True),
                request(upstream, actor=member, target=bot, web=True),
                request(upstream, target=bot),
            ][1:]
        )

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, errors = errors, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES[-1],), port, upstreams_per_route=0)
            proxy.enable_routes(ROUTES[:-1], port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert errors == reference
        for route in ROUTES:
            proxy.disable_route(route)
        ready()
        request(proxy.django_address, web=True)
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} deactivation TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered events, {len(audits)} audit records"
        )
        print(f"Median deactivation: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        RealmAuditLog.objects.filter(id__in=audits).delete()
        Confirmation.objects.filter(type=Confirmation.INVITATION, object_id__in=issued).delete()
        Confirmation.objects.filter(type=Confirmation.MULTIUSE_INVITE, object_id__in=links).delete()
        PreregistrationUser.objects.filter(id__in=issued).delete()
        MultiuseInvite.objects.filter(id__in=links).delete()
        ScheduledEmail.objects.filter(id__in=mail).delete()
        Session.objects.filter(session_key__in=session_keys).delete()
        human.delete()
        bot.delete()
        channel.delete()
        Recipient.objects.filter(id=recipient).delete()
        realm.can_access_all_users_group_id = original_visibility
        realm.save(update_fields=["can_access_all_users_group"])

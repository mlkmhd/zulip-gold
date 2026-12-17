# ruff: noqa: INP001
"""Compare account reactivation and its subscription and audience updates."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time

from check_api_key_write import cache_environment as key_cache_environment
from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_USER_REACTIVATE_CACHE_MANIFEST"
MAP = "user-reactivate-map.conf"
ROUTES = "user-reactivate-routes.conf"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}


def reactivate_environment(stage: Path) -> dict[str, str]:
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
    from zerver.lib.streams import create_stream_if_needed
    from zerver.lib.user_counts import realm_user_count_by_role
    from zerver.lib.user_groups import get_system_user_group_by_name
    from zerver.lib.users import get_user_ids_who_can_access_user
    from zerver.models import RealmAuditLog, Recipient, Subscription, UserGroupMembership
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
    target = create_user(
        email="stage-three-reactivate@example.invalid",
        password=None,
        realm=realm,
        full_name="Stage Three Reactivate",
    )
    channel, created = create_stream_if_needed(realm, "Stage Three Reactivate Public")
    assert created
    recipient = channel.recipient_id
    subscription = Subscription.objects.create(
        user_profile=target,
        recipient_id=recipient,
        is_user_active=True,
    )
    channel.subscriber_count = 1
    channel.save(update_fields=["subscriber_count"])
    group = get_system_user_group_by_name(SystemGroups.MEMBERS, realm.id)
    UserGroupMembership.objects.get_or_create(user_profile=target, user_group=group)
    change_user_is_active(target, False)
    key = user_profile_by_id_cache_key(target.id)
    errors: list[dict[str, object]] = []
    charges = dict.fromkeys(counters, 0)
    audits: list[int] = []

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request(
                "POST", admin.host, FORM, f"/api/v1/users/{target.id}/reactivate"
            )[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        *,
        actor: Actor = admin,
        web: bool = False,
        status: int = 200,
    ) -> float:
        base = "/json" if web else "/api/v1"
        route = f"{base}/users/{target.id}/reactivate?client=website"
        counter = counters[actor.id]
        headers = actor.web if web else actor.basic
        before = counter.sample()
        assert not get_user_profile_by_id(target.id).is_active
        assert cache_get(key) is not None
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe("POST", actor.host, {**headers, **FORM}, route)
        elapsed = (perf_counter() - start) * 1000
        body = json.loads(response[1])
        assert (response[0], peer) == (status, upstream), (response[0], peer, body, route)
        counter.record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="reactivate_user_backend",
            since=since,
            label=route,
        )
        if status != 200:
            errors.append(body)
            events.assert_empty()
            return elapsed
        assert body == {"result": "success", "msg": ""}
        assert cache_get(key) is None
        assert get_user_profile_by_id(target.id).is_active
        target.refresh_from_db()
        channel.refresh_from_db()
        subscription.refresh_from_db()
        assert target.is_active and channel.subscriber_count == 1 and subscription.is_user_active
        audit = RealmAuditLog.objects.filter(
            realm=realm,
            modified_user=target,
            event_type=AuditLogEventType.USER_REACTIVATED,
        ).latest("id")
        assert audit.acting_user_id == actor.id
        assert audit.extra_data == {RealmAuditLog.ROLE_COUNT: realm_user_count_by_role(realm)}
        audits.append(audit.id)
        viewers = set(get_user_ids_who_can_access_user(target))
        admins = {user.id for user in realm.get_human_admin_users()}
        peers = set(active_non_guest_user_ids(realm.id)) - {target.id}
        everybody = set(active_user_ids(realm.id))
        expected = [
            (
                viewers,
                {
                    "type": "realm_user",
                    "op": "update",
                    "person": {"user_id": target.id, "is_active": True},
                },
            ),
            (
                admins,
                {
                    "type": "realm_export_consent",
                    "user_id": target.id,
                    "consented": target.allow_private_data_export,
                },
            ),
            (
                peers,
                {
                    "type": "subscription",
                    "op": "peer_add",
                    "user_ids": [target.id],
                    "stream_ids": [channel.id],
                },
            ),
            (
                everybody,
                {
                    "type": "user_group",
                    "op": "add_members",
                    "group_id": group.id,
                    "user_ids": [target.id],
                },
            ),
        ]
        for recipients, payload in expected:
            event = events.next()
            assert set(event["users"]) == recipients
            assert event["event"] == payload, (event["event"], payload)
            events.count += 1
        events.assert_empty()
        change_user_is_active(target, False)
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        request(fallback, actor=member, status=400)
        return median(
            [
                request(upstream),
                request(upstream, web=True),
                request(upstream),
                request(upstream, web=True),
            ][1:]
        )

    try:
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
        request(proxy.django_address, web=True)
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} reactivation TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered events, {len(audits)} audit records"
        )
        print(f"Median reactivation: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        RealmAuditLog.objects.filter(id__in=audits).delete()
        target.delete()
        channel.delete()
        Recipient.objects.filter(id=recipient).delete()

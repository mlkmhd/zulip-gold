# ruff: noqa: INP001
"""Compare group membership writes, permissions, audits and events over TLS."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import NamedUserGroup

API = "/api/v1"
WEB = "/json"
MAP = "group-membership-write-map.conf"
ROUTES = "group-membership-write-routes.conf"
CONFIG = "ZULIP_RUST_GROUP_MEMBERSHIP_WRITES"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
OK = {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.actions.user_groups import create_user_group_in_database
    from zerver.lib.create_user import create_user
    from zerver.lib.user_groups import get_system_user_group_by_name
    from zerver.models import RealmAuditLog, UserGroupMembership, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups
    from zerver.models.realm_audit_logs import AuditLogEventType

    realm = member.user.realm
    client = get_client("website")
    nobody = get_system_user_group_by_name(SystemGroups.NOBODY, realm.id)
    everyone = get_system_user_group_by_name(SystemGroups.EVERYONE, realm.id)
    administrators = get_system_user_group_by_name(SystemGroups.ADMINISTRATORS, realm.id)
    bots = [
        create_user(
            email=f"stage-three-membership-{index}@example.invalid",
            password=None,
            realm=realm,
            full_name=f"Stage three membership bot {index}",
            bot_type=UserProfile.DEFAULT_BOT,
            bot_owner=admin.user,
        )
        for index in range(2)
    ]
    bot_ids = [bot.id for bot in bots]
    recipients = set(
        UserProfile.objects.filter(realm=realm, is_active=True).values_list("id", flat=True)
    )
    target = create_user_group_in_database(
        "Stage three group membership",
        [],
        realm,
        acting_user=admin.user,
        group_settings_map={
            "can_manage_group": nobody,
            "can_join_group": everyone,
            "can_leave_group": everyone,
            "can_add_members_group": administrators,
            "can_remove_members_group": administrators,
        },
    )
    memberships = UserGroupMembership.objects.filter(user_group=target)
    audit = RealmAuditLog.objects.filter(
        modified_user_group=target,
        event_type__in=[
            AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_ADDED,
            AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_REMOVED,
        ],
    )
    replies: list[dict[str, object]] = []
    counts = dict.fromkeys(counters, 0)
    last_audit_id = 0

    def url(base: str, group: NamedUserGroup) -> str:
        return f"{base}/user_groups/{group.id}/members"

    def request(
        base: str,
        upstream: str,
        fields: dict[str, list[int]],
        *,
        actor: Actor = member,
        group: NamedUserGroup = target,
        status: int = 200,
    ) -> float:
        counter = counters[actor.id]
        headers = actor.basic if base == API else actor.web
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        response, peer = proxy.observe(
            "POST",
            actor.host,
            {**headers, **FORM},
            f"{url(base, group)}?client=website&extra=1",
            body=urlencode({field: json.dumps(ids) for field, ids in fields.items()}),
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, base, status=status)
        counts[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="update_user_group_backend",
            since=since,
            label=base,
        )
        body = json.loads(response[1])
        if status == 200:
            assert body == OK
        replies.append(body)
        return elapsed

    def expect(*, add: bool, ids: list[int], actor: Actor = member) -> None:
        nonlocal last_audit_id
        rows = list(audit.filter(id__gt=last_audit_id).order_by("id"))
        assert [row.modified_user_id for row in rows] == ids
        for row in rows:
            last_audit_id = row.id
            assert row.acting_user_id == actor.id and not row.extra_data and not row.backfilled
            assert row.event_type == (
                AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_ADDED
                if add
                else AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_REMOVED
            )
        notice = events.next()
        assert set(notice["users"]) == recipients
        assert notice["event"] == {
            "type": "user_group",
            "op": "add_members" if add else "remove_members",
            "group_id": target.id,
            "user_ids": ids,
        }
        events.count += 1
        events.assert_empty()
        for user_id in ids:
            assert memberships.filter(user_profile_id=user_id).exists() is add

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", member.host, FORM, url(API, target), body="add=%5B1%5D")[
                0
            ]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def replay(upstream: str, fallback: str) -> tuple[float, float]:
        assert not memberships.exists()
        request(API, upstream, {"add": [member.id]})
        expect(add=True, ids=[member.id])
        request(WEB, fallback, {"add": [member.id]}, status=400)
        request(API, fallback, {"add": bot_ids}, status=400)
        request(WEB, fallback, {"add": [member.id]}, group=administrators, status=400)
        events.assert_empty()
        request(WEB, upstream, {"add": bot_ids}, actor=admin)
        expect(add=True, ids=bot_ids, actor=admin)
        # A combined request which fails on removal must also roll back its earlier insert.
        request(
            API, fallback, {"add": [admin.id], "delete": [900_000_000]}, actor=admin, status=400
        )
        assert not memberships.filter(user_profile_id=admin.id).exists()
        events.assert_empty()
        request(API, upstream, {"delete": bot_ids}, actor=admin)
        expect(add=False, ids=bot_ids, actor=admin)
        request(WEB, upstream, {"delete": [member.id]})
        expect(add=False, ids=[member.id])
        request(API, fallback, {"delete": [member.id]}, status=400)
        events.assert_empty()
        timings: list[tuple[float, float]] = []
        for _ in range(5):
            joined = request(API, upstream, {"add": [member.id]})
            expect(add=True, ids=[member.id])
            left = request(WEB, upstream, {"delete": [member.id]})
            expect(add=False, ids=[member.id])
            timings.append((joined, left))
        return median(row[0] for row in timings[1:]), median(row[1] for row in timings[1:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, replies = replies, []
        with rust_http_service(
            {**environment, "ZULIP_RUST_USER_GROUP_DETAIL_READ_PILOT": "1"}
        ) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert replies == reference
        before = counters[member.id].sample()
        headers = {**member.basic, **FORM}
        add = urlencode({"add": json.dumps([member.id])})
        assert proxy.request("POST", member.host, headers, url(API, target), body=add)[0] == 502
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        request(API, proxy.django_address, {"add": [member.id]})
        expect(add=True, ids=[member.id])
        request(WEB, proxy.django_address, {"delete": [member.id]})
        expect(add=False, ids=[member.id])
        for user_id, counter in counters.items():
            counter.verify_total(counts[user_id])
        activity.assert_empty()
        print(
            f"{proxy.requests} group membership TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered realm events"
        )
        print(f"Median group join: Django {django_ms[0]:.2f} ms, Rust {rust_ms[0]:.2f} ms")
        print(f"Median group leave: Django {django_ms[1]:.2f} ms, Rust {rust_ms[1]:.2f} ms")
    finally:
        RealmAuditLog.objects.filter(modified_user_group=target).delete()
        target.delete()
        for bot in bots:
            bot.delete()

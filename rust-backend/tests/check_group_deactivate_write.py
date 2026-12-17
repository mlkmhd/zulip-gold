# ruff: noqa: INP001
"""Compare group deactivation, in-use errors, audit entries and ordered events."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING

from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import NamedUserGroup

API = "/api/v1"
WEB = "/json"
MAP = "group-deactivate-write-map.conf"
ROUTES = "group-deactivate-write-routes.conf"
CONFIG = "ZULIP_RUST_GROUP_DEACTIVATE_WRITES"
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
    from zerver.lib.streams import create_stream_if_needed
    from zerver.lib.user_groups import get_system_user_group_by_name
    from zerver.models import (
        GroupGroupMembership,
        NamedUserGroup,
        RealmAuditLog,
        Recipient,
        UserGroup,
        UserProfile,
    )
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups
    from zerver.models.realm_audit_logs import AuditLogEventType

    realm = member.user.realm
    client = get_client("website")
    recipients = set(
        UserProfile.objects.filter(realm=realm, is_active=True).values_list("id", flat=True)
    )
    default_permission = realm.can_create_groups_id
    default_manage = realm.can_manage_all_groups_id
    nobody = get_system_user_group_by_name(SystemGroups.NOBODY, realm.id)
    owners = get_system_user_group_by_name(SystemGroups.OWNERS, realm.id)
    group_rows: list[NamedUserGroup] = []
    counts = dict.fromkeys(counters, 0)
    replies: list[dict[str, object]] = []

    def group(
        name: str, manager: NamedUserGroup = nobody, *, includes_member: bool = False
    ) -> NamedUserGroup:
        row = create_user_group_in_database(
            name,
            [member.user] if includes_member else [],
            realm,
            acting_user=member.user,
            group_settings_map={"can_manage_group": manager, "can_add_members_group": nobody},
        )
        group_rows.append(row)
        return row

    manager = group("Stage three deactivate manager", includes_member=True)
    target = group("Stage three deactivate target", manager, includes_member=True)
    via_channel = group("Stage three deactivate channel setting", manager)
    via_group = group("Stage three deactivate subgroup setting", manager)
    supergroup = group("Stage three deactivate supergroup")
    GroupGroupMembership.objects.create(supergroup=supergroup, subgroup=via_group)
    via_realm = group("Stage three deactivate anonymous setting", manager)
    setting_group = UserGroup.objects.create(realm=realm)
    GroupGroupMembership.objects.create(supergroup=setting_group, subgroup=via_realm)
    channel, created = create_stream_if_needed(
        realm, "Stage three deactivation channel", can_send_message_group=via_channel
    )
    assert created
    audit = RealmAuditLog.objects.filter(
        modified_user_group=target, event_type=AuditLogEventType.USER_GROUP_DEACTIVATED
    )
    last_audit_id = 0

    def path(base: str, id: int) -> str:
        return f"{base}/user_groups/{id}/deactivate"

    def request(
        base: str,
        upstream: str,
        *,
        id: int = target.id,
        actor: Actor = member,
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
            path(base, id) + "?client=website&extra=1",
            body="",
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, base, status=status)
        counts[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="deactivate_user_group",
            since=since,
            label=base,
        )
        reply = json.loads(response[1])
        if status == 200:
            assert reply == OK
        replies.append(reply)
        return elapsed

    def expect() -> None:
        nonlocal last_audit_id
        target.refresh_from_db()
        assert target.deactivated and list(target.direct_members.values_list("id", flat=True)) == [
            member.id
        ]
        log = audit.get(id__gt=last_audit_id)
        last_audit_id = log.id
        assert log.acting_user_id == member.id and not log.backfilled and not log.extra_data
        update = events.next()
        remove = events.next()
        assert set(update["users"]) == set(remove["users"]) == recipients
        assert update["event"] == {
            "type": "user_group",
            "op": "update",
            "group_id": target.id,
            "data": {"deactivated": True},
        }
        assert remove["event"] == {"type": "user_group", "op": "remove", "group_id": target.id}
        events.count += 2
        events.assert_empty()

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", member.host, FORM, path(API, target.id), body="")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def activate_target() -> None:
        NamedUserGroup.objects.filter(id=target.id).update(deactivated=False)

    def replay(upstream: str, fallback: str) -> float:
        activate_target()
        request(API, fallback, actor=admin, status=400)
        request(WEB, fallback, id=900_000_000, status=400)
        request(API, fallback, id=via_channel.id, status=400)
        request(WEB, fallback, id=via_group.id, status=400)
        request(API, fallback, id=via_realm.id, status=400)
        events.assert_empty()
        assert not NamedUserGroup.objects.filter(
            id__in=[via_channel.id, via_group.id, via_realm.id], deactivated=True
        ).exists()
        request(WEB, upstream)
        expect()
        request(API, fallback, status=400)
        events.assert_empty()
        times = []
        for _ in range(5):
            activate_target()
            times.append(request(API, upstream))
            expect()
        return median(times[1:])

    try:
        realm.can_manage_all_groups = owners
        realm.can_create_groups = setting_group
        realm.save(update_fields=["can_manage_all_groups", "can_create_groups"])
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, replies = replies, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert replies == reference
        activate_target()
        before = counters[member.id].sample()
        assert (
            proxy.request(
                "POST", member.host, {**member.basic, **FORM}, path(API, target.id), body=""
            )[0]
            == 502
        )
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        request(WEB, proxy.django_address)
        expect()
        for user_id, counter in counters.items():
            counter.verify_total(counts[user_id])
        activity.assert_empty()
        print(
            f"{proxy.requests} group deactivation TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered realm events"
        )
        print(f"Median group deactivation: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        realm.can_create_groups_id = default_permission
        realm.can_manage_all_groups_id = default_manage
        realm.save(update_fields=["can_create_groups", "can_manage_all_groups"])
        setting_group.delete()
        recipient = channel.recipient_id
        channel.delete()
        Recipient.objects.filter(id=recipient).delete()
        RealmAuditLog.objects.filter(modified_user_group__in=group_rows).delete()
        for row in reversed(group_rows):
            row.delete()

# ruff: noqa: INP001
"""Compare safe subgroup changes, cycle rejection and audit events through TLS."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING, cast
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
MAP = "user-group-details-read-write-map.conf"
ROUTES = "user-group-details-routes.conf"
CONFIG = "ZULIP_RUST_GROUP_SUBGROUPS_WRITES"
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
    from zerver.lib.user_groups import get_system_user_group_by_name
    from zerver.models import GroupGroupMembership, RealmAuditLog, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups
    from zerver.models.realm_audit_logs import AuditLogEventType

    realm = member.user.realm
    client = get_client("website")
    recipients = set(
        UserProfile.objects.filter(realm=realm, is_active=True).values_list("id", flat=True)
    )
    initial_management = realm.can_manage_all_groups_id
    nobody = get_system_user_group_by_name(SystemGroups.NOBODY, realm.id)
    owners = get_system_user_group_by_name(SystemGroups.OWNERS, realm.id)
    administrators = get_system_user_group_by_name(SystemGroups.ADMINISTRATORS, realm.id)
    groups: list[NamedUserGroup] = []
    replies: list[dict[str, object]] = []
    counts = dict.fromkeys(counters, 0)

    def group(
        name: str,
        *,
        manager: NamedUserGroup = nobody,
        add_permission: NamedUserGroup = nobody,
        include_member: bool = False,
    ) -> NamedUserGroup:
        row = create_user_group_in_database(
            name,
            [member.user] if include_member else [],
            realm,
            acting_user=member.user,
            group_settings_map={
                "can_add_members_group": add_permission,
                "can_manage_group": manager,
            },
        )
        groups.append(row)
        return row

    manager = group("Stage three subgroup manager", include_member=True)
    root = group("Stage three subgroup root", manager=manager, add_permission=administrators)
    branch = group("Stage three subgroup branch", manager=manager)
    leaf = group("Stage three subgroup leaf")
    other = group("Stage three subgroup other")
    GroupGroupMembership.objects.create(supergroup=branch, subgroup=leaf)
    audit = RealmAuditLog.objects.filter(
        modified_user_group__in=[root, branch, leaf, other],
        event_type__in=[
            AuditLogEventType.USER_GROUP_DIRECT_SUBGROUP_MEMBERSHIP_ADDED,
            AuditLogEventType.USER_GROUP_DIRECT_SUBGROUP_MEMBERSHIP_REMOVED,
            AuditLogEventType.USER_GROUP_DIRECT_SUPERGROUP_MEMBERSHIP_ADDED,
            AuditLogEventType.USER_GROUP_DIRECT_SUPERGROUP_MEMBERSHIP_REMOVED,
        ],
    )
    last_audit_id = 0

    def url(base: str, parent: NamedUserGroup) -> str:
        return f"{base}/user_groups/{parent.id}/subgroups"

    def request(
        base: str,
        upstream: str,
        fields: dict[str, list[int]],
        *,
        actor: Actor = member,
        parent: NamedUserGroup = root,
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
            f"{url(base, parent)}?client=website&extra=1",
            body=urlencode({field: json.dumps(ids) for field, ids in fields.items()}),
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, base, status=status)
        counts[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="update_subgroups_of_user_group",
            since=since,
            label=base,
        )
        reply = json.loads(response[1])
        if status == 200:
            assert reply == OK
        replies.append(reply)
        return elapsed

    def expect(*, add: bool, ids: list[int], actor: Actor = member) -> None:
        nonlocal last_audit_id
        rows = list(audit.filter(id__gt=last_audit_id).order_by("id"))
        assert len(rows) == len(ids) + 1
        last_audit_id = rows[-1].id
        parent_type = (
            AuditLogEventType.USER_GROUP_DIRECT_SUBGROUP_MEMBERSHIP_ADDED
            if add
            else AuditLogEventType.USER_GROUP_DIRECT_SUBGROUP_MEMBERSHIP_REMOVED
        )
        child_type = (
            AuditLogEventType.USER_GROUP_DIRECT_SUPERGROUP_MEMBERSHIP_ADDED
            if add
            else AuditLogEventType.USER_GROUP_DIRECT_SUPERGROUP_MEMBERSHIP_REMOVED
        )
        assert rows[0].modified_user_group_id == root.id and rows[0].event_type == parent_type
        assert sorted(rows[0].extra_data["subgroup_ids"]) == sorted(ids)
        assert sorted(cast(int, row.modified_user_group_id) for row in rows[1:]) == sorted(ids)
        assert all(
            row.event_type == child_type and row.extra_data == {"supergroup_ids": [root.id]}
            for row in rows[1:]
        )
        assert all(row.acting_user_id == actor.id for row in rows)
        notice = events.next()
        assert set(notice["users"]) == recipients
        event = cast(dict[str, object], notice["event"])
        event["direct_subgroup_ids"] = sorted(cast(list[int], event["direct_subgroup_ids"]))
        assert event == {
            "type": "user_group",
            "op": "add_subgroups" if add else "remove_subgroups",
            "group_id": root.id,
            "direct_subgroup_ids": sorted(ids),
        }
        events.count += 1
        events.assert_empty()
        existing = set(root.direct_subgroups.values_list("id", flat=True))
        assert all((id in existing) == add for id in ids)

    def check_shared_routes(upstream: str) -> None:
        # The same path selects a read or a write by its physical HTTP method.
        counter = counters[member.id]
        for base, headers in ((API, member.basic), (WEB, member.web)):
            for method, suffix, query, expected in (
                ("GET", "subgroups", "get_subgroups_of_user_group", {"subgroups": [leaf.id]}),
                ("HEAD", "members", "get_user_group_members", None),
            ):
                before = counter.sample()
                since = int(time())
                response, peer = proxy.observe(
                    method,
                    member.host,
                    headers,
                    f"{base}/user_groups/{branch.id}/{suffix}?client=website&direct_subgroup_only=true",
                )
                assert (response[0], peer) == (200, upstream), (response[0], peer, response[1])
                counter.record_allowed(before, response, base, status=200)
                counts[member.id] += 1
                activity.expect(
                    user_id=member.id, client_id=client.id, query=query, since=since, label=base
                )
                if expected is None:
                    assert not response[1]
                else:
                    body = json.loads(response[1])
                    for key, value in expected.items():
                        assert body[key] == value
        for base, headers, field, op in (
            (API, member.basic, "add", "add_members"),
            (WEB, member.web, "delete", "remove_members"),
        ):
            before = counter.sample()
            since = int(time())
            response, peer = proxy.observe(
                "POST",
                member.host,
                {**headers, **FORM},
                f"{base}/user_groups/{root.id}/members?client=website&extra=1",
                body=urlencode({field: json.dumps([member.id])}),
            )
            assert (response[0], peer) == (200, upstream), (response[0], peer, response[1])
            assert json.loads(response[1]) == OK
            counter.record_allowed(before, response, base, status=200)
            counts[member.id] += 1
            activity.expect(
                user_id=member.id,
                client_id=client.id,
                query="update_user_group_backend",
                since=since,
                label=base,
            )
            notice = events.next()
            assert set(notice["users"]) == recipients
            assert notice["event"] == {
                "type": "user_group",
                "op": op,
                "group_id": root.id,
                "user_ids": [member.id],
            }
            events.count += 1
        events.assert_empty()
        assert not root.direct_members.exists()

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            data = urlencode({"add": json.dumps([branch.id])})
            status = proxy.request("POST", member.host, FORM, url(API, root), body=data)[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def replay(upstream: str, fallback: str) -> tuple[float, float]:
        assert not root.direct_subgroups.exists()
        request(API, upstream, {"add": [branch.id, other.id, other.id]})
        expect(add=True, ids=[branch.id, other.id])
        request(WEB, fallback, {"add": [branch.id]}, status=400)
        request(API, fallback, {"add": [root.id]}, parent=branch, status=400)
        request(API, fallback, {"delete": [branch.id]}, actor=admin, status=400)
        request(WEB, fallback, {"add": [9_000_000_000]}, status=400)
        events.assert_empty()
        request(WEB, upstream, {"delete": [other.id, branch.id]})
        expect(add=False, ids=[branch.id, other.id])
        request(WEB, upstream, {"add": [other.id]}, actor=admin)
        expect(add=True, ids=[other.id], actor=admin)
        request(API, upstream, {"delete": [other.id]})
        expect(add=False, ids=[other.id])
        assert list(branch.direct_subgroups.values_list("id", flat=True)) == [leaf.id]
        timings: list[tuple[float, float]] = []
        for _ in range(5):
            added = request(API, upstream, {"add": [branch.id]})
            expect(add=True, ids=[branch.id])
            removed = request(API, upstream, {"delete": [branch.id]})
            expect(add=False, ids=[branch.id])
            timings.append((added, removed))
        return median(row[0] for row in timings[1:]), median(row[1] for row in timings[1:])

    try:
        realm.can_manage_all_groups = owners
        realm.save(update_fields=["can_manage_all_groups"])
        ready()
        check_shared_routes(proxy.django_address)
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, replies = replies, []
        with rust_http_service(
            {
                **environment,
                "ZULIP_RUST_USER_GROUP_DETAIL_READ_PILOT": "1",
                "ZULIP_RUST_GROUP_MEMBERSHIP_WRITES": "1",
            }
        ) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            check_shared_routes(upstream)
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert replies == reference
        before = counters[member.id].sample()
        headers = {**member.basic, **FORM}
        add = urlencode({"add": json.dumps([branch.id])})
        assert proxy.request("POST", member.host, headers, url(API, root), body=add)[0] == 502
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        request(WEB, proxy.django_address, {"add": [branch.id]})
        expect(add=True, ids=[branch.id])
        request(API, proxy.django_address, {"delete": [branch.id]})
        expect(add=False, ids=[branch.id])
        for user_id, counter in counters.items():
            counter.verify_total(counts[user_id])
        activity.assert_empty()
        print(
            f"{proxy.requests} group detail and subgroup TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered realm events and audit batches"
        )
        print(f"Median subgroup add: Django {django_ms[0]:.2f} ms, Rust {rust_ms[0]:.2f} ms")
        print(f"Median subgroup removal: Django {django_ms[1]:.2f} ms, Rust {rust_ms[1]:.2f} ms")
    finally:
        realm.can_manage_all_groups_id = initial_management
        realm.save(update_fields=["can_manage_all_groups"])
        RealmAuditLog.objects.filter(modified_user_group__in=groups).delete()
        for row in reversed(groups):
            row.delete()

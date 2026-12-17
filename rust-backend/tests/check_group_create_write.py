# ruff: noqa: INP001
"""Compare user group creation, default permissions, audits and realm events."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from typing import cast
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/user_groups/create"
WEB = "/json/user_groups/create"
MAP = "group-create-write-map.conf"
ROUTES = "group-create-write-routes.conf"
CONFIG = "ZULIP_RUST_GROUP_CREATE_WRITES"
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
    from zerver.lib.user_groups import get_system_user_group_by_name
    from zerver.models import NamedUserGroup, Realm, RealmAuditLog, UserGroup, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups
    from zerver.models.realm_audit_logs import AuditLogEventType

    realm = member.user.realm
    client = get_client("website")
    users = set(
        UserProfile.objects.filter(realm=realm, is_active=True).values_list("id", flat=True)
    )
    nobody = get_system_user_group_by_name(SystemGroups.NOBODY, realm.id)
    everyone = get_system_user_group_by_name(SystemGroups.EVERYONE, realm.id)
    administrators = get_system_user_group_by_name(SystemGroups.ADMINISTRATORS, realm.id)
    members = get_system_user_group_by_name(SystemGroups.MEMBERS, realm.id)
    initial_permission = realm.can_create_groups_id
    initial_plan = realm.plan_type
    group_ids: list[int] = []
    responses: list[dict[str, object]] = []
    counts = dict.fromkeys(counters, 0)

    def permission(group: NamedUserGroup) -> None:
        realm.can_create_groups = group
        realm.save(update_fields=["can_create_groups"])

    def request(
        route: str,
        upstream: str,
        fields: dict[str, str],
        *,
        actor: Actor = member,
        status: int = 200,
    ) -> tuple[dict[str, object], float]:
        counter = counters[actor.id]
        headers = actor.basic if route == API else actor.web
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        response, peer = proxy.observe(
            "POST",
            actor.host,
            {**headers, **FORM},
            f"{route}?client=website&extra=1",
            body=urlencode(fields),
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, route, status=status)
        counts[actor.id] += 1
        activity.expect(
            user_id=actor.id, client_id=client.id, query="add_user_group", since=since, label=route
        )
        return json.loads(response[1]), elapsed

    def create(route: str, upstream: str, name: str, description: str, ids: list[int]) -> float:
        reply, elapsed = request(
            route, upstream, {"name": name, "description": description, "members": json.dumps(ids)}
        )
        id = cast(int, reply.pop("group_id"))
        group_ids.append(id)
        assert reply == OK
        responses.append(reply)
        group = NamedUserGroup.objects.get(id=id, realm=realm)
        assert (
            group.name == name
            and group.description == description
            and group.creator_id == member.id
        )
        assert not group.deactivated and not group.is_system_group
        expected_members = sorted(set(ids))
        assert sorted(group.direct_members.values_list("id", flat=True)) == expected_members
        assert not group.direct_subgroups.exists()
        assert group.can_add_members_group_id != group.can_manage_group_id
        for manager in (group.can_add_members_group, group.can_manage_group):
            assert manager.realm_id == realm.id and not hasattr(manager, "named_user_group")
            assert list(manager.direct_members.values_list("id", flat=True)) == [member.id]
        assert (group.can_join_group_id, group.can_remove_members_group_id) == (
            nobody.id,
            nobody.id,
        )
        assert (group.can_leave_group_id, group.can_mention_group_id) == (everyone.id, everyone.id)
        audits = list(RealmAuditLog.objects.filter(modified_user_group_id=id).order_by("id"))
        assert [row.event_type for row in audits] == [AuditLogEventType.USER_GROUP_CREATED] + [
            AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_ADDED
        ] * len(expected_members)
        assert audits[0].modified_user_id is None
        assert sorted(cast(int, row.modified_user_id) for row in audits[1:]) == expected_members
        assert all(
            row.acting_user_id == member.id and not row.extra_data and not row.backfilled
            for row in audits
        )
        notice = events.next()
        assert set(notice["users"]) == users
        assert group.date_created is not None
        creator_perm = {"direct_members": [member.id], "direct_subgroups": []}
        event = cast(dict[str, object], notice["event"])
        group_payload = cast(dict[str, object], event["group"])
        group_payload["members"] = sorted(cast(list[int], group_payload["members"]))
        assert event == {
            "type": "user_group",
            "op": "add",
            "for_reactivation": False,
            "group": {
                "id": id,
                "name": name,
                "description": description,
                "creator_id": member.id,
                "date_created": int(group.date_created.timestamp()),
                "members": expected_members,
                "direct_subgroup_ids": [],
                "deactivated": False,
                "is_system_group": False,
                "can_add_members_group": creator_perm,
                "can_join_group": nobody.id,
                "can_leave_group": everyone.id,
                "can_manage_group": creator_perm,
                "can_mention_group": everyone.id,
                "can_remove_members_group": nobody.id,
            },
        }
        events.count += 1
        events.assert_empty()
        return elapsed

    def cleanup() -> None:
        for group in NamedUserGroup.objects.filter(id__in=group_ids):
            anonymous = [group.can_add_members_group_id, group.can_manage_group_id]
            RealmAuditLog.objects.filter(modified_user_group=group).delete()
            group.delete()
            UserGroup.objects.filter(id__in=anonymous, named_user_group__isnull=True).delete()
        group_ids.clear()

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request(
                "POST", member.host, FORM, API, body="name=ready&description=&members=%5B%5D"
            )[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        valid = {"name": "Stage three group create", "description": "", "members": "[]"}
        permission(administrators)
        reply, _ = request(API, fallback, valid, status=400)
        responses.append(reply)
        permission(members)
        create(WEB, upstream, valid["name"], "", [])
        create(
            API,
            upstream,
            "گروه مهاجرت آزمایشی",
            "Group background",
            [admin.id, member.id, admin.id],
        )
        for fields in (
            valid,
            {**valid, "name": "role:invalid"},
            {**valid, "name": "Missing member", "members": "[9000000000]"},
        ):
            reply, _ = request(WEB, fallback, fields, status=400)
            responses.append(reply)
        realm.plan_type = Realm.PLAN_TYPE_LIMITED
        realm.save(update_fields=["plan_type"])
        try:
            reply, _ = request(
                API, fallback, {**valid, "name": "Stage three limited group"}, status=400
            )
            responses.append(reply)
        finally:
            realm.plan_type = initial_plan
            realm.save(update_fields=["plan_type"])
        events.assert_empty()
        return median(
            create(API, upstream, f"Stage three warm group {index}", "", []) for index in range(5)
        )

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, responses = responses, []
        cleanup()
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert responses == reference
        before = counters[member.id].sample()
        headers = {**member.basic, **FORM}
        assert (
            proxy.request(
                "POST", member.host, headers, API, body="name=down&description=&members=%5B%5D"
            )[0]
            == 502
        )
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        create(WEB, proxy.django_address, "Stage three group rollback", "", [])
        counters[member.id].verify_total(counts[member.id])
        assert counters[admin.id].sample().arrival is None
        activity.assert_empty()
        print(
            f"{proxy.requests} group creation TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered group events and audits"
        )
        print(f"Median group creation: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        realm.can_create_groups_id = initial_permission
        realm.plan_type = initial_plan
        realm.save(update_fields=["can_create_groups", "plan_type"])
        cleanup()

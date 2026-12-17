# ruff: noqa: INP001
"""Compare group metadata, permissions, reactivation and ordered events over private TLS."""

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
    from zerver.models import NamedUserGroup, UserProfile

API = "/api/v1"
WEB = "/json"
MAP = "group-metadata-write-map.conf"
ROUTES = "group-metadata-write-routes.conf"
CONFIG = "ZULIP_RUST_GROUP_METADATA_WRITES"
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
    from zerver.models import (
        GroupGroupMembership,
        NamedUserGroup,
        RealmAuditLog,
        UserGroup,
        UserGroupMembership,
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
    nobody = get_system_user_group_by_name(SystemGroups.NOBODY, realm.id)
    administrators = get_system_user_group_by_name(SystemGroups.ADMINISTRATORS, realm.id)
    owners = get_system_user_group_by_name(SystemGroups.OWNERS, realm.id)
    original_management = realm.can_manage_all_groups_id
    original_workplace = realm.workplace_users_group_id
    groups: list[NamedUserGroup] = []
    responses: list[dict[str, object]] = []
    reactivation_payloads: list[dict[str, object]] = []
    counts = dict.fromkeys(counters, 0)

    def set_management(group: NamedUserGroup) -> None:
        realm.can_manage_all_groups = group
        realm.save(update_fields=["can_manage_all_groups"])

    def group(
        name: str, members: list[UserProfile], manager: NamedUserGroup = nobody
    ) -> NamedUserGroup:
        new = create_user_group_in_database(
            name,
            members,
            realm,
            acting_user=member.user,
            description="Initial description",
            group_settings_map={"can_manage_group": manager},
        )
        groups.append(new)
        return new

    sub = group("Stage three delegates", [member.user])
    manager = group("Stage three managers", [])
    GroupGroupMembership.objects.create(supergroup=manager, subgroup=sub)
    target = group("Stage three metadata", [member.user, admin.user], manager)
    GroupGroupMembership.objects.create(supergroup=target, subgroup=sub)
    mention = UserGroup.objects.create(realm=realm)
    UserGroupMembership.objects.create(user_group=mention, user_profile=member.user)
    GroupGroupMembership.objects.create(supergroup=mention, subgroup=sub)
    target.can_mention_group = mention
    target.save(update_fields=["can_mention_group"])
    inactive = UserProfile.objects.filter(realm=realm, is_active=False).first()
    if inactive is not None:
        UserGroupMembership.objects.create(user_group=target, user_profile=inactive)
        UserGroupMembership.objects.create(user_group=mention, user_profile=inactive)
    reactivations = RealmAuditLog.objects.filter(
        modified_user_group=target, event_type=AuditLogEventType.USER_GROUP_REACTIVATED
    )
    audit = RealmAuditLog.objects.filter(
        modified_user_group=target,
        event_type__in=[
            AuditLogEventType.USER_GROUP_NAME_CHANGED,
            AuditLogEventType.USER_GROUP_DESCRIPTION_CHANGED,
        ],
    )
    permission_audits = RealmAuditLog.objects.filter(
        modified_user_group=target,
        event_type=AuditLogEventType.USER_GROUP_GROUP_BASED_SETTING_CHANGED,
    )
    last_audit_id = 0
    last_permission_audit = 0

    def url(base: str, id: int) -> str:
        return f"{base}/user_groups/{id}"

    def request(
        base: str,
        upstream: str,
        fields: dict[str, str],
        *,
        who: Actor = member,
        id: int = target.id,
        status: int = 200,
    ) -> float:
        counter = counters[who.id]
        headers = who.basic if base == API else who.web
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        response, peer = proxy.observe(
            "PATCH",
            who.host,
            {**headers, **FORM},
            f"{url(base, id)}?client=website&extra=1",
            body=urlencode(fields),
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, base, status=status)
        counts[who.id] += 1
        activity.expect(
            user_id=who.id, client_id=client.id, query="edit_user_group", since=since, label=base
        )
        reply = json.loads(response[1])
        if status == 200:
            assert reply == OK
        responses.append(reply)
        return elapsed

    def expect(
        *changes: tuple[str, str, str], actor: Actor = member, deactivated: bool = False
    ) -> None:
        nonlocal last_audit_id
        rows = list(audit.filter(id__gt=last_audit_id).order_by("id"))
        assert len(rows) == len(changes)
        for row, (field, old, new) in zip(rows, changes, strict=True):
            last_audit_id = row.id
            assert row.acting_user_id == actor.id
            assert row.event_type == (
                AuditLogEventType.USER_GROUP_NAME_CHANGED
                if field == "name"
                else AuditLogEventType.USER_GROUP_DESCRIPTION_CHANGED
            )
            assert row.extra_data == {RealmAuditLog.OLD_VALUE: old, RealmAuditLog.NEW_VALUE: new}
            notice = events.next()
            assert set(notice["users"]) == recipients
            event = {
                "type": "user_group",
                "op": "update",
                "group_id": target.id,
                "data": {field: new},
            }
            if field == "name":
                event["deactivated"] = deactivated
            assert notice["event"] == event, (notice, event)
            events.count += 1
        events.assert_empty()

    def expect_reactivation(who: Actor, name: str, description: str, previous: int) -> None:
        target.refresh_from_db()
        assert not target.deactivated
        audit_row = reactivations.filter(id__gt=previous).get()
        assert audit_row.acting_user_id == who.id
        assert audit_row.extra_data == {}
        update = events.next()
        assert set(update["users"]) == recipients
        assert update["event"] == {
            "type": "user_group",
            "op": "update",
            "group_id": target.id,
            "data": {"deactivated": False},
        }
        add = events.next()
        assert set(add["users"]) == recipients
        event = add["event"]
        payload = event.pop("group")
        assert event == {"type": "user_group", "op": "add", "for_reactivation": True}
        member_ids = [member.id, admin.id]
        if inactive is not None:
            member_ids.append(inactive.id)
        assert sorted(payload["members"]) == sorted(member_ids)
        payload["members"] = sorted(payload["members"])
        assert payload["direct_subgroup_ids"] == [sub.id]
        assert payload["id"] == target.id
        assert payload["name"] == name
        assert payload["description"] == description
        assert payload["can_manage_group"] == manager.id
        assert payload["can_mention_group"] == {
            "direct_members": [member.id],
            "direct_subgroups": [sub.id],
        }
        assert payload["deactivated"] is False
        assert payload["is_system_group"] is False
        assert payload["creator_id"] == member.id
        assert target.date_created is not None
        assert payload["date_created"] == int(target.date_created.timestamp())
        reactivation_payloads.append(payload)
        events.count += 2
        events.assert_empty()

    def expect_permissions(*changes: tuple[str, object, object]) -> None:
        nonlocal last_permission_audit
        rows = list(permission_audits.filter(id__gt=last_permission_audit).order_by("id"))
        assert len(rows) == len(changes)
        for row, (field, old, new) in zip(rows, changes, strict=True):
            last_permission_audit = row.id
            assert row.acting_user_id == member.id
            assert row.extra_data == {"property": field, "1": old, "2": new}
            notice = events.next()
            assert set(notice["users"]) == recipients
            assert notice["event"] == {
                "type": "user_group",
                "op": "update",
                "group_id": target.id,
                "data": {field: new},
            }
            events.count += 1
        events.assert_empty()

    def compare_permissions(upstream: str, fallback: str) -> None:
        inline = {"direct_members": [member.id], "direct_subgroups": [sub.id]}
        member_only = {"direct_members": [member.id], "direct_subgroups": []}
        empty = {"direct_members": [], "direct_subgroups": []}
        only_manager = {"direct_members": [], "direct_subgroups": [manager.id]}
        request(
            API,
            upstream,
            {
                "can_remove_members_group": json.dumps({"new": administrators.id}),
                "can_join_group": json.dumps({"old": empty, "new": inline}),
            },
        )
        expect_permissions(
            ("can_join_group", nobody.id, inline),
            ("can_remove_members_group", nobody.id, administrators.id),
        )
        target.refresh_from_db()
        original_inline = target.can_join_group_id
        assert target.can_remove_members_group_id == administrators.id
        assert list(target.can_join_group.direct_members.values_list("id", flat=True)) == [
            member.id
        ]
        assert list(target.can_join_group.direct_subgroups.values_list("id", flat=True)) == [sub.id]
        request(WEB, upstream, {"can_join_group": json.dumps({"old": inline, "new": inline})})
        expect_permissions()
        request(
            WEB,
            fallback,
            {
                "description": "Changed then reverted",
                "can_join_group": json.dumps({"old": nobody.id, "new": member_only}),
            },
            status=400,
        )
        expect_permissions()
        expect()
        request(WEB, upstream, {"can_join_group": json.dumps({"old": inline, "new": member_only})})
        expect_permissions(("can_join_group", inline, member_only))
        target.refresh_from_db()
        assert target.can_join_group_id == original_inline
        request(
            API,
            upstream,
            {
                "can_join_group": json.dumps({"old": member_only, "new": only_manager}),
                "can_remove_members_group": json.dumps({"old": administrators.id, "new": empty}),
            },
        )
        expect_permissions(
            ("can_join_group", member_only, manager.id),
            ("can_remove_members_group", administrators.id, nobody.id),
        )
        assert not UserGroup.objects.filter(id=original_inline).exists()
        realm.workplace_users_group = target
        realm.save(update_fields=["workplace_users_group"])
        request(WEB, fallback, {"can_join_group": json.dumps({"new": member_only})}, status=400)
        expect_permissions()
        request(WEB, upstream, {"can_join_group": json.dumps({"old": only_manager, "new": empty})})
        expect_permissions(("can_join_group", manager.id, nobody.id))
        realm.workplace_users_group_id = original_workplace
        realm.save(update_fields=["workplace_users_group"])
        target.refresh_from_db()
        assert target.can_join_group_id == target.can_remove_members_group_id == nobody.id

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request(
                "PATCH", member.host, FORM, url(API, target.id), body="description=ready"
            )[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        original_name = "Stage three metadata"
        new_name = "گروه آزمون"
        NamedUserGroup.objects.filter(id=target.id).update(
            name=original_name, description="Initial description", deactivated=False
        )
        set_management(owners)
        request(API, upstream, {"description": "Updated", "name": new_name})
        expect(("name", original_name, new_name), ("description", "Initial description", "Updated"))
        request(WEB, upstream, {"name": new_name, "description": "Updated"})
        expect()
        request(
            WEB, fallback, {"name": manager.name, "description": "Discarded duplicate"}, status=400
        )
        request(API, fallback, {"name": "@invalid"}, status=400)
        request(WEB, fallback, {"description": "Unauthorized"}, who=admin, status=400)
        request(API, fallback, {"name": "Protected"}, id=administrators.id, who=admin, status=400)
        request(WEB, fallback, {"name": "Missing"}, id=9_000_000_000, status=400)
        expect()
        target.refresh_from_db()
        assert (target.name, target.description, target.can_manage_group_id) == (
            new_name,
            "Updated",
            manager.id,
        )
        set_management(administrators)
        request(API, upstream, {"description": "Admin update"}, who=admin)
        expect(("description", "Updated", "Admin update"), actor=admin)
        NamedUserGroup.objects.filter(id=target.id).update(deactivated=True)
        request(WEB, upstream, {"name": "Deactivated name"})
        expect(("name", new_name, "Deactivated name"), deactivated=True)
        before_reactivation = reactivations.values_list("id", flat=True).last() or 0
        request(WEB, upstream, {"deactivated": "true"})
        target.refresh_from_db()
        assert target.deactivated
        events.assert_empty()
        assert not reactivations.filter(id__gt=before_reactivation).exists()
        request(API, upstream, {"deactivated": "false"}, who=admin)
        expect_reactivation(admin, "Deactivated name", "Admin update", before_reactivation)
        before_reactivation = reactivations.values_list("id", flat=True).last()
        request(WEB, upstream, {"deactivated": "false"})
        events.assert_empty()
        assert not reactivations.filter(id__gt=before_reactivation).exists()
        NamedUserGroup.objects.filter(id=target.id).update(deactivated=True)
        request(WEB, upstream, {"deactivated": "false"})
        expect_reactivation(member, "Deactivated name", "Admin update", before_reactivation)
        request(WEB, fallback, {"deactivated": "123"}, status=400)
        events.assert_empty()
        compare_permissions(upstream, fallback)
        timings: list[float] = []
        old = "Admin update"
        for index in range(6):
            new = f"Description {index}"
            timings.append(request(API, upstream, {"description": new}))
            expect(("description", old, new))
            old = new
        return median(timings[2:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, responses = responses, []
        reference_payloads, reactivation_payloads = reactivation_payloads, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert responses == reference
            assert reactivation_payloads == reference_payloads
        before = counters[member.id].sample()
        headers = {**member.basic, **FORM}
        assert (
            proxy.request(
                "PATCH", member.host, headers, url(API, target.id), body="description=down"
            )[0]
            == 502
        )
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        request(WEB, proxy.django_address, {"description": "Rollback"})
        expect(("description", "Description 5", "Rollback"))
        for user_id, counter in counters.items():
            counter.verify_total(counts[user_id])
        activity.assert_empty()
        print(
            f"{proxy.requests} group metadata TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered realm events and audits"
        )
        print(f"Median group description PATCH: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        realm.can_manage_all_groups_id = original_management
        realm.workplace_users_group_id = original_workplace
        realm.save(update_fields=["can_manage_all_groups", "workplace_users_group"])
        RealmAuditLog.objects.filter(modified_user_group__in=groups).delete()
        for row in reversed(groups):
            row.delete()
        mention.delete()

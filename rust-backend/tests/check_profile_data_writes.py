# ruff: noqa: INP001
"""Replay custom profile value writes on both aliases over private TLS."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/users/me/profile_data"
WEB = "/json/users/me/profile_data"
MAP = "profile-data-write-map.conf"
ROUTES = "profile-data-write-routes.conf"


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.users import get_user_ids_who_can_access_user
    from zerver.models import CustomProfileField, CustomProfileFieldValue, Message, NamedUserGroup
    from zerver.models.clients import get_client

    realm = member.user.realm
    client = get_client("website")
    original_policy = realm.can_access_all_users_group_id
    members = NamedUserGroup.objects.get(realm=realm, name="role:members", is_system_group=True)
    definitions = CustomProfileField.objects.filter(realm=realm, name__startswith="Rust proof ")
    assert not definitions.exists()
    before_messages = Message.objects.filter(realm=realm).count()
    results: list[dict[str, object]] = []
    values = CustomProfileFieldValue.objects.filter(user_profile=member.user, field__in=definitions)

    def request(
        method: str,
        path: str,
        person: Actor,
        data: object,
        upstream: str,
        status: int = 200,
    ) -> float:
        auth = person.basic if path == API else person.web
        counter = counters[person.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            method,
            person.host,
            {**auth, "Content-Type": "application/x-www-form-urlencoded"},
            path + "?client=website&extra=1",
            body=urlencode({"data": json.dumps(data)}),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        activity.expect(
            user_id=person.id,
            client_id=client.id,
            query="update_user_custom_profile_data"
            if method == "PATCH"
            else "remove_user_custom_profile_data",
            since=since,
            label=path,
        )
        reply = json.loads(response[1])
        results.append(reply)
        if status == 200:
            assert reply == {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
        return elapsed

    def expected_event(person: Actor, field: int, value: str | None, rendered: str | None) -> None:
        notice = events.next()
        assert set(notice["users"]) == set(get_user_ids_who_can_access_user(person.user))
        custom = {"id": field, "value": value}
        if rendered:
            custom["rendered_value"] = rendered
        assert notice["event"] == {
            "type": "realm_user",
            "op": "update",
            "person": {"user_id": person.id, "custom_profile_field": custom},
        }, notice["event"]
        events.count += 1

    def ready() -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            available = all(
                proxy.request(
                    "PATCH",
                    member.host,
                    {"Content-Type": "application/x-www-form-urlencoded"},
                    path,
                    body="data=%5B%5D",
                )[0]
                in {401, 403}
                for path in (API, WEB)
            )
            consecutive = consecutive + 1 if available else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    try:
        realm.can_access_all_users_group_id = members.id
        realm.save(update_fields=["can_access_all_users_group"])
        cases = [
            (CustomProfileField.SHORT_TEXT, "Verifier", "Verifier", "<p>Verifier</p>"),
            (
                CustomProfileField.PARAGRAPH,
                "Private synthetic paragraph",
                "Private synthetic paragraph",
                "<p>Private synthetic paragraph</p>",
            ),
            (CustomProfileField.DROPDOWN, "0", "0", None),
            (CustomProfileField.DATE, "2024-02-29", "2024-02-29", None),
            (
                CustomProfileField.URL,
                "https://example.com/a?q=b",
                "https://example.com/a?q=b",
                None,
            ),
            (CustomProfileField.USER, [admin.id, member.id], f"[{admin.id},{member.id}]", None),
            (CustomProfileField.EXTERNAL_ACCOUNT, "fixture", "fixture", None),
            (CustomProfileField.PRONOUNS, "they/them", "they/them", None),
        ]
        fields = [
            definitions.create(
                realm=realm,
                name=f"Rust proof {kind}",
                field_type=kind,
                field_data='{"0": {"text": "Proof", "order": "1"}}'
                if kind == CustomProfileField.DROPDOWN
                else "",
            )
            for kind, _, _, _ in cases
        ]
        locked = definitions.create(
            realm=realm,
            name="Rust proof locked",
            field_type=CustomProfileField.PRONOUNS,
            editable_by_user=False,
        )
        data = [
            {"id": field.id, "value": case[1]} for field, case in zip(fields, cases, strict=True)
        ]
        expected = {
            field.id: (stored, rendered)
            for field, (_, _, stored, rendered) in zip(fields, cases, strict=True)
        }

        def stored() -> dict[int, tuple[str, str | None]]:
            return {
                field: (value, rendered)
                for field, value, rendered in values.values_list(
                    "field_id", "value", "rendered_value"
                )
            }

        def replay(upstream: str, fallback: str) -> float:
            request("PATCH", API, member, data[:4], upstream)
            request("PATCH", WEB, member, data[4:], upstream)
            for field in fields:
                expected_event(member, field.id, *expected[field.id])
            assert stored() == expected

            timings = [request("PATCH", API, member, data, upstream) for _ in range(6)]
            events.assert_empty()
            request("PATCH", WEB, member, [{"id": locked.id, "value": "locked"}], fallback, 400)
            request("PATCH", WEB, admin, [{"id": locked.id, "value": "admin override"}], upstream)
            expected_event(admin, locked.id, "admin override", None)
            request("DELETE", API, admin, [locked.id], upstream)
            expected_event(admin, locked.id, None, None)

            # Rejection of one entry rolls back every value in the batch.
            request("DELETE", API, member, [fields[0].id, locked.id], fallback, 400)
            request(
                "PATCH", WEB, member, [{"id": fields[3].id, "value": "2023-02-29"}], fallback, 400
            )
            assert stored() == expected
            events.assert_empty()

            rich = [{"id": fields[0].id, "value": "**Formatted proof**"}]
            request("PATCH", WEB, member, rich, fallback)
            expected_event(
                member,
                fields[0].id,
                "**Formatted proof**",
                "<p><strong>Formatted proof</strong></p>",
            )
            request("DELETE", WEB, member, [field.id for field in fields[:4]], upstream)
            request("DELETE", API, member, [field.id for field in fields[4:]], upstream)
            for field in fields:
                expected_event(member, field.id, None, None)
            request("DELETE", WEB, member, [fields[0].id, fields[0].id], upstream)
            request("PATCH", WEB, member, [], upstream)
            assert stored() == {}
            events.assert_empty()
            return median(timings[2:])

        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        django_replies, results = results, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert results == django_replies
        assert proxy.request("PATCH", member.host, member.basic, API)[0] == 502
        proxy.disable_route(ROUTES)
        ready()
        request("DELETE", WEB, member, [], proxy.django_address)
        events.assert_empty()
        activity.assert_empty()
        counters[member.id].verify_total(33)
        counters[admin.id].verify_total(4)
        assert events.count == 38
        assert Message.objects.filter(realm=realm).count() == before_messages
        print(
            f"{proxy.requests} profile data TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered profile events"
        )
        print(
            f"Median unchanged PATCH over four warmed samples: Django {django_ms:.2f} ms, "
            f"Rust {rust_ms:.2f} ms"
        )
    finally:
        CustomProfileFieldValue.objects.filter(field__in=definitions).delete()
        definitions.delete()
        realm.can_access_all_users_group_id = original_policy
        realm.save(update_fields=["can_access_all_users_group"])

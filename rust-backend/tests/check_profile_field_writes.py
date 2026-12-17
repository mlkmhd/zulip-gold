# ruff: noqa: INP001
"""Rehearse custom profile field writes and their realm notifications."""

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

API = "/api/v1/realm/profile_fields"
WEB = "/json/realm/profile_fields"
MAP = "profile-fields-write-map.conf"
ROUTES = "profile-fields-routes.conf"
PREFIX = "Stage three field"


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.models import CustomProfileField, CustomProfileFieldValue, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.custom_profile_fields import custom_profile_fields_for_realm

    client = get_client("website")
    realm = admin.user.realm
    members = set(
        UserProfile.objects.filter(realm=realm, is_active=True).values_list("id", flat=True)
    )
    fields = CustomProfileField.objects.filter(realm=realm)
    test_fields = fields.filter(name__startswith=PREFIX)
    assert not test_fields.exists()
    initial = list(fields.values_list("id", "order", "display_in_profile_summary"))

    def request(
        method: str,
        path: str,
        upstream: str,
        *,
        params: dict[str, str] | None = None,
        status: int = 200,
        actor: Actor = admin,
    ) -> tuple[dict[str, object], float]:
        headers = actor.basic if path.startswith("/api/") else actor.web
        counter = counters[actor.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        result, peer = proxy.observe(
            method,
            actor.host,
            {**headers, "Content-Type": "application/x-www-form-urlencoded"},
            path + "?client=website&extra=1",
            body=urlencode(params or {}),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (result[0], peer) == (status, upstream), (result[0], peer, result[1])
        counter.record_allowed(before, result, path, status=status)
        if method == "POST":
            handler = "create_realm_custom_profile_field"
        elif method == "DELETE":
            handler = "delete_realm_custom_profile_field"
        elif method == "GET":
            handler = "list_realm_custom_profile_fields"
        elif path in (API, WEB):
            handler = "reorder_realm_custom_profile_fields"
        else:
            handler = "update_realm_custom_profile_field"
        activity.expect(
            user_id=actor.id, client_id=client.id, query=handler, since=since, label=path
        )
        return json.loads(result[1]), elapsed

    def current() -> list[object]:
        return [field.as_dict() for field in custom_profile_fields_for_realm(realm.id)]

    def check_event() -> None:
        message = events.next()
        assert set(message["users"]) == members
        assert message["event"] == {"type": "custom_profile_fields", "fields": current()}
        events.count += 1

    def add(path: str, upstream: str, suffix: str, **params: str) -> CustomProfileField:
        name = f"{PREFIX} {suffix}"
        reply, _ = request(
            "POST",
            path,
            upstream,
            params={"name": name, "field_type": "1", **params},
        )
        field = test_fields.get(name=name)
        assert reply["id"] == field.id and reply["ignored_parameters_unsupported"] == ["extra"]
        assert field.order == field.id
        check_event()
        return field

    def remove(path: str, upstream: str, field: CustomProfileField) -> None:
        reply, _ = request("DELETE", f"{path}/{field.id}", upstream)
        assert reply == {"result": "success", "msg": ""}
        assert not fields.filter(id=field.id).exists()
        assert not CustomProfileFieldValue.objects.filter(field=field).exists()
        check_event()

    def restore() -> None:
        test_fields.delete()
        for id, order, summary in initial:
            fields.filter(id=id).update(order=order, display_in_profile_summary=summary)

    def replay(upstream: str, fallback: str) -> tuple[list[dict[str, object]], float]:
        fields.update(display_in_profile_summary=False)
        first = add(API, upstream, "A", use_for_user_matching="true")
        second = add(
            WEB, upstream, "B", field_type="2", required="true", display_in_profile_summary="true"
        )
        assert first.use_for_user_matching and second.required and second.display_in_profile_summary
        label = f"{PREFIX} updated"
        reply, _ = request(
            "PATCH",
            f"{WEB}/{first.id}",
            upstream,
            params={
                "name": f" {label} ",
                "editable_by_user": "false",
                "display_in_profile_summary": "true",
            },
        )
        first.refresh_from_db()
        assert (
            first.name == label and not first.editable_by_user and first.display_in_profile_summary
        )
        assert reply["ignored_parameters_unsupported"] == ["extra"]
        check_event()
        limit, _ = request(
            "POST",
            API,
            upstream,
            params={
                "name": f"{PREFIX} limited",
                "field_type": "1",
                "display_in_profile_summary": "true",
            },
            status=400,
        )
        duplicate, _ = request(
            "PATCH", f"{API}/{second.id}", upstream, params={"name": first.name}, status=400
        )
        invalid, _ = request("PATCH", WEB, upstream, params={"order": "[]"}, status=400)
        order = [second.id, *(id for id, _, _ in initial), first.id, 0, second.id]
        reply, _ = request("PATCH", API, upstream, params={"order": json.dumps(order)})
        assert reply["ignored_parameters_unsupported"] == ["extra"]
        assert dict(fields.values_list("id", "order")) == {
            id: index for index, id in enumerate(order) if id != 0
        }
        check_event()
        denied, _ = request(
            "POST",
            WEB,
            upstream,
            params={"name": f"{PREFIX} denied", "field_type": "1"},
            status=400,
            actor=member,
        )
        missing, _ = request("DELETE", f"{API}/0", upstream, status=400)
        choices = add(
            API,
            fallback,
            "choices",
            field_type="3",
            field_data='{"one":{"text":"First choice","order":"1"}}',
        )
        assert choices.field_type == CustomProfileField.DROPDOWN
        timings = []
        for index in range(6):
            changed, elapsed = request(
                "PATCH", f"{API}/{second.id}", upstream, params={"hint": f"Sample {index}"}
            )
            assert changed["ignored_parameters_unsupported"] == ["extra"]
            check_event()
            timings.append(elapsed)
        CustomProfileFieldValue.objects.create(
            field=first, user_profile=member.user, value="sample"
        )
        remove(WEB, upstream, first)
        remove(API, upstream, second)
        remove(WEB, upstream, choices)
        listed, _ = request("GET", API, upstream)
        assert listed == {"result": "success", "msg": "", "custom_fields": current()}
        events.assert_empty()
        restore()
        return [limit, duplicate, invalid, denied, missing], median(timings[2:])

    def ready(upstream: str) -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            result, peer = proxy.observe("GET", admin.host, {}, API)
            consecutive = consecutive + 1 if (result[0], peer) == (401, upstream) else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    try:
        ready(proxy.django_address)
        expected, django_ms = replay(proxy.django_address, proxy.django_address)
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            actual, rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert actual == expected

        before = counters[admin.id].sample()
        assert proxy.request("GET", admin.host, admin.basic, API)[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready(proxy.django_address)
        rollback = add(WEB, proxy.django_address, "rollback")
        remove(WEB, proxy.django_address, rollback)
        activity.assert_empty()
        counters[admin.id].verify_total(40)
        counters[member.id].verify_total(2)
        assert events.count == 30
        print(
            f"{proxy.requests} profile field TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} realm events"
        )
        print(
            f"Median field PATCH over four warmed samples: Django {django_ms:.2f} ms, "
            f"Rust {rust_ms:.2f} ms"
        )
    finally:
        restore()

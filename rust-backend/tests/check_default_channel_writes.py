# ruff: noqa: INP001
"""Compare default channel mutations and organization events on both HTTP aliases."""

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

API = "/api/v1"
WEB = "/json"
MAP = "default-channels-write-map.conf"
ROUTES = "default-channels-write-routes.conf"


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.actions.default_streams import default_stream_groups_to_dicts_sorted
    from zerver.lib.default_streams import get_default_stream_ids_for_realm
    from zerver.lib.streams import create_stream_if_needed
    from zerver.models import DefaultStream, DefaultStreamGroup, Recipient, Subscription
    from zerver.models.clients import get_client
    from zerver.models.users import active_non_guest_user_ids

    realm = admin.user.realm
    client = get_client("website")
    first, _ = create_stream_if_needed(realm, "Stage three default 01")
    second, _ = create_stream_if_needed(realm, "Stage three default 02")
    third, _ = create_stream_if_needed(realm, "Stage three default 03")
    private, _ = create_stream_if_needed(realm, "Stage three private default", invite_only=True)
    Subscription.objects.create(
        user_profile=admin.user, recipient_id=private.recipient_id, active=True, is_user_active=True
    )
    recipients = set(active_non_guest_user_ids(realm.id))
    defaults = DefaultStream.objects.filter(realm=realm)
    groups = DefaultStreamGroup.objects.filter(realm=realm)
    initial_ids = get_default_stream_ids_for_realm(realm.id)
    initial_groups = default_stream_groups_to_dicts_sorted(groups.all())
    name = "Stage three group proof"
    edited_name = f"{name} renamed"
    old_description = "Channels for the original group"
    new_description = "Channels for the renamed group"
    temporary_groups = groups.filter(name__in=[name, edited_name])
    responses: list[dict[str, object]] = []

    def request(
        method: str,
        base: str,
        suffix: str,
        upstream: str,
        activity_name: str,
        form: dict[str, int | str],
        *,
        actor: Actor = admin,
        status: int = 200,
    ) -> float:
        route = f"{base}{suffix}?client=website&extra=1"
        auth = actor.basic if base == API else actor.web
        counter = counters[actor.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            method,
            actor.host,
            {**auth, "Content-Type": "application/x-www-form-urlencoded"},
            route,
            body=urlencode(form),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1], route)
        counter.record_allowed(before, response, route, status=status)
        activity.expect(
            user_id=actor.id, client_id=client.id, query=activity_name, since=since, label=route
        )
        payload = json.loads(response[1])
        responses.append(payload)
        if status == 200:
            assert payload == {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
        return elapsed

    def event(data: dict[str, object]) -> None:
        packet = events.next()
        assert len(packet["users"]) == len(recipients)
        assert set(packet["users"]) == recipients
        assert packet["event"] == data, (packet["event"], data)
        events.count += 1

    def default_event(added: bool) -> None:
        expected = initial_ids | {first.id} if added else initial_ids
        observed = get_default_stream_ids_for_realm(realm.id)
        assert observed == expected
        event({"type": "default_streams", "default_streams": list(observed)})

    def group_event(*, overrides: list[dict[str, object]] | None = None) -> None:
        expected = (
            default_stream_groups_to_dicts_sorted(groups.all())
            if overrides is None
            else sorted([*initial_groups, *overrides], key=lambda value: value["name"])
        )
        event({"type": "default_stream_groups", "default_stream_groups": expected})

    def def_request(
        add: bool,
        upstream: str,
        base: str = API,
        *,
        stream: int = first.id,
        actor: Actor = admin,
        status: int = 200,
    ) -> float:
        return request(
            "POST" if add else "DELETE",
            base,
            "/default_streams",
            upstream,
            "add_default_stream" if add else "remove_default_stream",
            {"stream_id": stream},
            actor=actor,
            status=status,
        )

    def ready() -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            response = proxy.request(
                "POST",
                admin.host,
                {"Content-Type": "application/x-www-form-urlencoded"},
                f"{API}/default_streams",
                body=f"stream_id={first.id}",
            )
            consecutive = consecutive + 1 if response[0] == 401 else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        assert get_default_stream_ids_for_realm(realm.id) == initial_ids
        assert not temporary_groups.exists()
        def_request(True, fallback, WEB, actor=member, status=400)
        def_request(True, fallback, stream=private.id, status=400)
        events.assert_empty()
        def_request(True, upstream)
        default_event(True)
        def_request(True, upstream, WEB)
        events.assert_empty()
        def_request(False, upstream, WEB)
        default_event(False)
        def_request(False, upstream)
        default_event(False)
        request(
            "POST",
            WEB,
            "/default_stream_groups/create",
            upstream,
            "create_default_stream_group",
            {
                "group_name": name,
                "description": old_description,
                "stream_names": json.dumps([second.name]),
            },
        )
        group = temporary_groups.get(name=name)
        assert list(group.streams.values_list("id", flat=True)) == [second.id]
        group_event()
        detail = f"/default_stream_groups/{group.id}"
        request(
            "PATCH",
            API,
            detail,
            upstream,
            "update_default_stream_group_info",
            {"new_group_name": edited_name, "new_description": new_description},
        )
        group.refresh_from_db()
        assert group.name == edited_name and group.description == new_description
        group_event(overrides=[{**group.to_dict(), "description": old_description}])
        group_event()

        def change_members(
            add: bool, names: list[str], expected_upstream: str, status: int = 200
        ) -> None:
            request(
                "PATCH",
                WEB if status == 200 else API,
                detail + "/streams",
                expected_upstream,
                "update_default_stream_group_streams",
                {"op": "add" if add else "remove", "stream_names": json.dumps(names)},
                status=status,
            )

        change_members(True, [first.name.lower()], upstream)
        assert group.to_dict()["streams"] == [first.id, second.id]
        group_event()
        change_members(True, [third.name, first.name], fallback, status=400)
        assert group.to_dict()["streams"] == [first.id, second.id, third.id]
        events.assert_empty()
        change_members(False, [third.name], upstream)
        assert group.to_dict()["streams"] == [first.id, second.id]
        group_event()
        change_members(False, [third.name], fallback, status=400)
        events.assert_empty()
        request("DELETE", WEB, detail, upstream, "remove_default_stream_group", {})
        assert not temporary_groups.exists()
        group_event()
        times = []
        for iteration in range(6):
            add = iteration % 2 == 0
            times.append(def_request(add, upstream, API if add else WEB))
            default_event(add)
        return median(times[2:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, responses = responses, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert responses == reference
        before = counters[admin.id].sample()
        assert proxy.request("POST", admin.host, admin.basic, f"{API}/default_streams")[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        def_request(True, proxy.django_address, WEB)
        default_event(True)
        activity.assert_empty()
        events.assert_empty()
        assert events.count == 31
        counters[admin.id].verify_total(37)
        counters[member.id].verify_total(2)
        print(
            f"{proxy.requests} default channel TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered organization events"
        )
        print(
            f"Median warmed default channel mutation: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms"
        )
    finally:
        temporary_groups.delete()
        defaults.filter(stream=first).delete()
        for channel in (first, second, third, private):
            recipient = channel.recipient_id
            channel.delete()
            Recipient.objects.filter(id=recipient).delete()

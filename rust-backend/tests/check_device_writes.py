# ruff: noqa: INP001
"""Compare authenticated device writes, owner events and rollback over TLS."""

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

REGISTER = "/api/v1/register_client_device"
REMOVE = "/api/v1/remove_client_device"
MAP = "device-write-map.conf"
ROUTES = "device-write-routes.conf"
CONFIG = "ZULIP_RUST_DEVICE_WRITES"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
OK = {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}


def exercise(
    proxy: PrivateReadProxy,
    other: Actor,
    owner: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.models.clients import get_client
    from zerver.models.devices import Device

    client = get_client("website")
    counter = counters[owner.id]
    other_before = counters[other.id].sample().arrival
    listener = {
        name: value for name, value in environment.items() if name != "ZULIP_RUST_WEB_POST_SCHEME"
    }
    replies: list[dict[str, object]] = []
    device_ids = []
    charges = 0

    def request(
        route: str,
        upstream: str,
        data: dict[str, str],
        *,
        status: int = 200,
    ) -> tuple[dict[str, object], float]:
        nonlocal charges
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        response, peer = proxy.observe(
            "POST",
            owner.host,
            {**owner.basic, **FORM},
            f"{route}?client=website&extra=1",
            body=urlencode(data),
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, route, status=status)
        charges += 1
        activity.expect(
            user_id=owner.id,
            client_id=client.id,
            query="register_device" if route == REGISTER else "remove_device",
            since=since,
            label=route,
        )
        return json.loads(response[1]), elapsed

    def notice(operation: str, device_id: int) -> None:
        assert events.next() == {
            "event": {"type": "device", "op": operation, "device_id": device_id},
            "users": [owner.id],
        }
        events.count += 1
        events.assert_empty()

    def register(upstream: str) -> tuple[int, float]:
        reply, elapsed = request(REGISTER, upstream, {})
        id = cast(int, reply.pop("device_id"))
        device_ids.append(id)
        assert reply == OK
        replies.append(reply)
        record = Device.objects.get(id=id, user=owner.user)
        assert (
            record.push_key is None
            and record.push_token_id is None
            and record.pending_push_token_id is None
        )
        notice("add", id)
        return id, elapsed

    def remove(upstream: str, id: int) -> float:
        reply, elapsed = request(REMOVE, upstream, {"device_id": str(id)})
        assert reply == OK
        replies.append(reply)
        assert not Device.objects.filter(id=id).exists()
        notice("remove", id)
        return elapsed

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", owner.host, FORM, REGISTER, body="")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    foreign = Device.objects.create(user=other.user)
    device_ids.append(foreign.id)

    def replay(upstream: str, fallback: str) -> tuple[float, float]:
        id, _ = register(upstream)
        second_id, _ = register(upstream)
        assert second_id != id
        Device.objects.filter(id=id).update(
            push_key=b"synthetic", push_token_id=1, push_token_kind="fcm"
        )
        remove(upstream, id)
        remove(upstream, second_id)
        for fields, peer in (
            ({"device_id": str(id)}, upstream),
            ({"device_id": str(foreign.id)}, upstream),
            ({"device_id": "invalid"}, fallback),
            ({}, fallback),
        ):
            reply, _ = request(REMOVE, peer, fields, status=400)
            replies.append(reply)
            events.assert_empty()
        assert Device.objects.filter(id=foreign.id, user=other.user).exists()
        timings: list[tuple[float, float]] = []
        for _ in range(5):
            id, registered = register(upstream)
            removed = remove(upstream, id)
            timings.append((registered, removed))
        return median(t[0] for t in timings[1:]), median(t[1] for t in timings[1:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, replies = replies, []
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert replies == reference, (reference, replies)
        before = counter.sample()
        assert (
            proxy.request("POST", owner.host, {**owner.basic, **FORM}, REGISTER, body="")[0] == 502
        )
        assert counter.sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        id, _ = register(proxy.django_address)
        remove(proxy.django_address, id)
        counter.verify_total(charges)
        assert counters[other.id].sample().arrival == other_before
        events.assert_empty()
        activity.assert_empty()
        print(
            f"{proxy.requests} device TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered owner events"
        )
        print(f"Median device registration: Django {django_ms[0]:.2f} ms, Rust {rust_ms[0]:.2f} ms")
        print(f"Median device removal: Django {django_ms[1]:.2f} ms, Rust {rust_ms[1]:.2f} ms")
    finally:
        Device.objects.filter(id__in=device_ids).delete()

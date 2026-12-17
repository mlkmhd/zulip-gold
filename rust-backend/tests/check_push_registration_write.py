# ruff: noqa: INP001
"""Compare encrypted push registration writes without running external workers."""

from __future__ import annotations

import base64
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
    from zerver.models import Device

API = "/api/v1/mobile_push/register"
WEB = "/json/mobile_push/register"
MAP = "push-registration-write-map.conf"
ROUTES = "push-registration-write-routes.conf"
CONFIG = "ZULIP_RUST_PUSH_REGISTRATION_MOBILE_SHARDS"
SHARDS = 3
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
OK = {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}


def encoded(bytes_value: bytes) -> str:
    return base64.b64encode(bytes_value).decode()


def exercise(
    proxy: PrivateReadProxy,
    other: Actor,
    owner: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.timestamp import datetime_to_timestamp
    from zerver.models import Device
    from zerver.models.clients import get_client

    client = get_client("website")
    counter = counters[owner.id]
    other_before = counters[other.id].sample().arrival
    queue = f"missedmessage_mobile_notifications_shard{owner.id % SHARDS + 1}"
    assert events.channel.queue_declare(queue, durable=True).method.message_count == 0
    device = Device.objects.create(user=owner.user)
    foreign = Device.objects.create(user=other.user)
    fresh = Device.objects.create(user=owner.user)
    replies: list[dict[str, object]] = []
    charges = jobs = 0

    def key(number: int, id: int) -> dict[str, str]:
        return {"push_key": encoded(b"1" + bytes([number]) * 32), "push_key_id": str(id)}

    def token(id: int, kind: str) -> dict[str, str]:
        return {
            "token_kind": kind,
            "token_id": encoded(id.to_bytes(8, "big", signed=True)),
            "bouncer_public_key": "synthetic public key",
            "encrypted_push_registration": "synthetic encrypted registration",
        }

    def request(
        route: str,
        upstream: str,
        data: dict[str, str],
        *,
        target: Device = device,
        status: int = 200,
    ) -> float:
        nonlocal charges
        headers = owner.basic if route == API else owner.web
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        response, peer = proxy.observe(
            "POST",
            owner.host,
            {**headers, **FORM},
            f"{route}?client=website&extra=1",
            body=urlencode({"device_id": str(target.id), **data}),
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer)
        counter.record_allowed(before, response, route, status=status)
        charges += 1
        activity.expect(
            user_id=owner.id,
            client_id=client.id,
            query="register_push_device",
            since=since,
            label=route,
        )
        body = json.loads(response[1])
        if status == 200:
            assert body == OK
        replies.append(body)
        return elapsed

    def expect(*, key_id: int | None = None, pending: dict[str, str] | None = None) -> None:
        nonlocal jobs
        device.refresh_from_db()
        expected: dict[str, object] = {"type": "device", "op": "update", "device_id": device.id}
        if key_id is not None:
            expected["push_key_id"] = key_id
            assert device.push_key_id == key_id
        if pending is not None:
            assert device.push_token_last_updated_timestamp is not None
            expected.update(
                pending_push_token_id=pending["token_id"],
                push_token_last_updated_timestamp=datetime_to_timestamp(
                    device.push_token_last_updated_timestamp
                ),
                push_registration_error_code=None,
            )
            assert device.pending_push_token_id == int.from_bytes(
                base64.b64decode(pending["token_id"]), "big", signed=True
            )
            assert device.push_registration_error_code is None
            _, _, body = events.channel.basic_get(queue, auto_ack=True)
            assert body is not None
            assert json.loads(body) == {
                "type": "register_push_device_to_bouncer",
                "payload": {
                    "user_profile_id": owner.id,
                    "device_id": device.id,
                    "bouncer_public_key": pending["bouncer_public_key"],
                    "encrypted_push_registration": pending["encrypted_push_registration"],
                    "token_id_base64": pending["token_id"],
                },
            }
            jobs += 1
        assert events.next() == {"event": expected, "users": [owner.id]}
        events.count += 1
        quiet()

    def quiet() -> None:
        events.assert_empty()
        assert events.channel.queue_declare(queue, passive=True).method.message_count == 0

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            data = urlencode({"device_id": str(device.id), **key(3, 10)})
            status = proxy.request("POST", owner.host, FORM, API, body=data)[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        devices = Device.objects.filter(id=device.id)
        devices.update(
            push_key=None,
            push_key_id=None,
            push_token_id=None,
            pending_push_token_id=None,
            push_token_kind=None,
            push_token_last_updated_timestamp=None,
            push_registration_error_code=None,
        )
        init_token = token(21, "apns")
        init = {**key(21, 21), **init_token}
        request(API, upstream, init)
        expect(key_id=21, pending=init_token)
        assert device.push_token_id is None and device.push_token_kind == "apns"
        assert bytes(device.push_key or b"") == base64.b64decode(init["push_key"])
        request(WEB, fallback, token(22, "fcm"), status=400)
        quiet()
        # Simulate the test worker's successful result without contacting a push service.
        devices.update(push_token_id=21, pending_push_token_id=None)
        request(WEB, upstream, init)
        request(API, upstream, init_token)
        quiet()
        request(WEB, upstream, key(22, 2**32 - 1))
        expect(key_id=2**32 - 1)
        request(API, upstream, key(22, 2**32 - 1))
        quiet()
        next_token = token(-22, "fcm")
        request(WEB, upstream, next_token)
        expect(pending=next_token)
        assert device.push_token_kind == "apns" and device.push_token_id == 21
        devices.update(push_registration_error_code="REQUEST_EXPIRED")
        new_token = token(23, "fcm")
        request(API, upstream, {**key(23, 23), **new_token})
        expect(key_id=23, pending=new_token)
        assert device.push_token_kind == "fcm" and device.push_token_id == 21
        request(WEB, fallback, key(5, 5), target=foreign, status=400)
        request(API, fallback, key(5, 5), target=fresh, status=400)
        request(API, fallback, {"push_key": "invalid", "push_key_id": "5"}, status=400)
        quiet()
        timings: list[float] = []
        for number in range(24, 30):
            timings.append(request(API, upstream, key(number, number)))
            expect(key_id=number)
        assert device.pending_push_token_id == 23 and device.push_token_id == 21
        return median(timings[2:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, replies = replies, []
        with rust_http_service({**environment, CONFIG: str(SHARDS)}) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert replies == reference
        before = counter.sample()
        headers = {**owner.basic, **FORM}
        data = urlencode({"device_id": str(device.id), **key(31, 31)})
        assert proxy.request("POST", owner.host, headers, API, body=data)[0] == 502
        assert counter.sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        request(WEB, proxy.django_address, key(31, 31))
        expect(key_id=31)
        counter.verify_total(charges)
        assert counters[other.id].sample().arrival == other_before
        activity.assert_empty()
        print(
            f"{proxy.requests} push registration TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered device events and {jobs} mobile queue jobs"
        )
        print(f"Median key rotation: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        Device.objects.filter(id__in=[device.id, foreign.id, fresh.id]).delete()

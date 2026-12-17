# ruff: noqa: INP001
"""Compare local FCM and APNs device token writes over private TLS."""

from __future__ import annotations

import json
from secrets import token_hex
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
FCM = "/users/me/android_gcm_reg_id"
APNS = "/users/me/apns_device_token"
MAP = "push-token-write-map.conf"
ROUTES = "push-token-write-routes.conf"
CONFIG = "ZULIP_RUST_LOCAL_PUSH_TOKEN_WRITES"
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
    from zerver.lib.push_notifications import uses_notification_bouncer
    from zerver.models import PushDeviceToken
    from zerver.models.clients import get_client

    assert not uses_notification_bouncer()
    client = get_client("website")
    counter = counters[owner.id]
    other_before = counters[other.id].sample().arrival
    token = "Rust-fixture-FCM-" + token_hex(8)
    apns_token = f"A0\t{token_hex(8)}\nD2"
    ios_app_id = "org.example.synthetic"
    rows = PushDeviceToken.objects.filter(user=owner.user, token__in=[token, apns_token])
    replies: list[dict[str, object]] = []
    charges = 0

    def request(
        method: str,
        base: str,
        suffix: str,
        upstream: str,
        data: dict[str, str],
        *,
        status: int = 200,
    ) -> float:
        nonlocal charges
        route = f"{base}{suffix}?client=website&extra=1"
        headers = owner.basic if base == API else owner.web
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        response, peer = proxy.observe(
            method, owner.host, {**headers, **FORM}, route, body=urlencode(data)
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer)
        counter.record_allowed(before, response, route, status=status)
        charges += 1
        query = {
            ("POST", FCM): "add_android_reg_id",
            ("DELETE", FCM): "remove_android_reg_id",
            ("POST", APNS): "add_apns_device_token",
            ("DELETE", APNS): "remove_apns_device_token",
        }[method, suffix]
        if data.get("method") == "DELETE":
            query = "remove_android_reg_id"
        activity.expect(
            user_id=owner.id, client_id=client.id, query=query, since=since, label=route
        )
        body = json.loads(response[1])
        if status == 200 and "method" not in data:
            assert body == OK
        replies.append(body)
        return elapsed

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", owner.host, FORM, API + FCM, body="token=ready")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    foreign = PushDeviceToken.objects.create(user=other.user, token=token, kind=PushDeviceToken.FCM)

    def fcm_cycle(upstream: str) -> tuple[float, float]:
        create = request("POST", API, FCM, upstream, {"token": token})
        row = rows.get(token=token)
        assert row.kind == PushDeviceToken.FCM and row.ios_app_id is None
        remove = request("DELETE", WEB, FCM, upstream, {"token": token})
        assert not rows.filter(id=row.id).exists()
        assert PushDeviceToken.objects.filter(id=foreign.id).exists()
        return create, remove

    def replay(upstream: str, fallback: str) -> tuple[float, float]:
        assert not rows.exists()
        request("POST", WEB, APNS, upstream, {"token": apns_token, "appid": ios_app_id})
        row = rows.get(token=apns_token)
        assert row.kind == PushDeviceToken.APNS and row.ios_app_id == ios_app_id
        request(
            "POST",
            API,
            APNS,
            upstream,
            {"token": apns_token.lower(), "appid": "org.example.changed"},
        )
        unchanged = rows.get(token=apns_token)
        assert (unchanged.id, unchanged.ios_app_id, unchanged.last_updated) == (
            row.id,
            ios_app_id,
            row.last_updated,
        )
        request("DELETE", API, APNS, upstream, {"token": apns_token.upper()})
        assert not rows.exists()
        request("DELETE", WEB, APNS, upstream, {"token": apns_token}, status=400)
        request("POST", API, APNS, fallback, {"token": "ax", "appid": ios_app_id}, status=400)
        request("POST", WEB, APNS, fallback, {"token": "aa", "appid": "/bad"}, status=400)
        request("POST", API, FCM, fallback, {"token": ""}, status=400)
        request("POST", WEB, FCM, upstream, {"token": token})
        request("DELETE", API, FCM, upstream, {"token": token.lower()}, status=400)
        request("POST", API, FCM, fallback, {"token": token, "method": "DELETE"})
        assert not rows.exists()
        assert PushDeviceToken.objects.filter(id=foreign.id).exists()
        timings = [fcm_cycle(upstream) for _ in range(5)]
        return median(row[0] for row in timings[1:]), median(row[1] for row in timings[1:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, replies = replies, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert replies == reference
        before = counter.sample()
        headers = {**owner.basic, **FORM}
        assert (
            proxy.request("POST", owner.host, headers, API + FCM, body=urlencode({"token": token}))[
                0
            ]
            == 502
        )
        assert counter.sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        fcm_cycle(proxy.django_address)
        counter.verify_total(charges)
        assert counters[other.id].sample().arrival == other_before
        events.assert_empty()
        activity.assert_empty()
        print(
            f"{proxy.requests} local push token TLS requests, {activity.count} quota charges and activities"
        )
        print(f"Median FCM registration: Django {django_ms[0]:.2f} ms, Rust {rust_ms[0]:.2f} ms")
        print(f"Median FCM removal: Django {django_ms[1]:.2f} ms, Rust {rust_ms[1]:.2f} ms")
    finally:
        PushDeviceToken.objects.filter(
            user=owner.user, token__in=[token, apns_token, apns_token.lower()]
        ).delete()
        foreign.delete()

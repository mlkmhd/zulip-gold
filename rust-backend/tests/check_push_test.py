# ruff: noqa: INP001
"""Replay authenticated test notifications through a loopback push bouncer."""

from __future__ import annotations

import json
from base64 import b64encode
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode
from uuid import UUID

from check_draft_workflow import Actor, Events
from check_video_call_create import Provider
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_PUSH_TEST_CONFIG"
MAP = "push-test-map.conf"
ROUTES = "push-test-routes.conf"
PATH = "/mobile_push/test_notification"
REMOTE = "/api/v1/remotes/push/test_notification"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
ORG_ID = str(UUID(int=8, version=4))
ORG_KEY = "synthetic-fixture-bouncer-key"


def settings_for(provider: Provider) -> dict[str, str | bool]:
    return {
        "ZULIP_SERVICES_URL": provider.url,
        "ZULIP_ORG_ID": ORG_ID,
        "ZULIP_ORG_KEY": ORG_KEY,
        "ZULIP_SERVICE_PUSH_NOTIFICATIONS": True,
    }


def push_environment(provider: Provider, stage: Path) -> dict[str, str]:
    from version import ZULIP_VERSION
    from zerver.models import Realm

    realm = Realm.objects.get(string_id="zulip")
    path = stage / "push-test-config.json"
    path.touch(mode=0o600)
    path.write_text(
        json.dumps(
            {
                "services_url": provider.url,
                "organization_id": ORG_ID,
                "organization_key": ORG_KEY,
                "server_version": ZULIP_VERSION,
                "external_host": settings.EXTERNAL_HOST,
                "realm_urls": {realm.id: realm.url},
            }
        )
    )
    return {CONFIG: str(path)}


def exercise(
    provider: Provider,
    proxy: PrivateReadProxy,
    actor: Actor,
    peer: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.push_notifications import get_base_payload
    from zerver.models import PushDeviceToken
    from zerver.models.clients import get_client

    realm = actor.user.realm
    client = get_client("website")
    charges = dict.fromkeys(counters, 0)
    observations: list[object] = []
    namespace = "push-test-fixture-"
    assert not PushDeviceToken.objects.filter(user_id__in=counters).exists()
    devices = [
        PushDeviceToken.objects.create(
            user=actor.user, token=namespace + "apns", kind=PushDeviceToken.APNS
        ),
        PushDeviceToken.objects.create(
            user=actor.user, token=namespace + "fcm", kind=PushDeviceToken.FCM
        ),
    ]
    foreign = PushDeviceToken.objects.create(
        user=peer.user, token=namespace + "peer", kind=PushDeviceToken.FCM
    )
    auth = "Basic " + b64encode(f"{ORG_ID}:{ORG_KEY}".encode("ascii")).decode("ascii")

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", actor.host, FORM, f"/api/v1{PATH}")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        *,
        token: str | None = None,
        web: bool = False,
        expected: tuple[PushDeviceToken, ...] = (),
        status: int = 200,
        rejected: bool = False,
    ) -> float:
        counter = counters[actor.id]
        prior = counter.sample()
        since = int(time())
        for _ in expected:
            reply = (
                {
                    "result": "error",
                    "msg": "Device not recognized by the push bouncer",
                    "code": "INVALID_REMOTE_PUSH_DEVICE_TOKEN",
                }
                if rejected
                else {"result": "success", "msg": ""}
            )
            provider.replies.put((400 if rejected else 200, json.dumps(reply).encode()))
        path = f"{'/json' if web else '/api/v1'}{PATH}?client=website&extra=1"
        start = perf_counter()
        response, observed = proxy.observe(
            "POST",
            actor.host,
            {**(actor.web if web else actor.basic), **FORM},
            path,
            body=urlencode({"token": token} if token is not None else {}),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], observed) == (status, upstream), (response, observed)
        counter.record_allowed(prior, response, path, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="send_test_push_notification_api",
            since=since,
            label=path,
        )
        body = json.loads(response[1])
        if status == 200:
            assert body == {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
        else:
            assert body["code"] == (
                "INVALID_REMOTE_PUSH_DEVICE_TOKEN" if rejected else "INVALID_PUSH_DEVICE_TOKEN"
            )
        received = []
        for _ in expected:
            url, authorization, _, payload = provider.payloads.get(timeout=3)
            assert (url, authorization) == (REMOTE, auth)
            assert payload == {
                "realm_uuid": str(realm.uuid),
                "user_uuid": str(actor.user.uuid),
                "user_id": actor.id,
                "token": payload["token"],
                "token_kind": payload["token_kind"],
                "base_payload": get_base_payload(actor.user),
            }
            received.append((payload["token"], payload["token_kind"]))
        assert sorted(received) == sorted((item.token, item.kind) for item in expected)
        assert provider.replies.empty() and provider.payloads.empty()
        observations.append(
            (
                body,
                {
                    h: response[2][h]
                    for h in ("Content-Type", "Content-Language", "Vary", "Cache-Control")
                },
            )
        )
        events.assert_empty()
        return elapsed

    def replay(upstream: str) -> float:
        request(upstream, token=foreign.token, status=400)
        request(upstream, token=foreign.token, status=400, web=True)
        first = request(upstream, token=devices[0].token, expected=(devices[0],))
        second = request(upstream, expected=tuple(devices), web=True)
        request(upstream, token=devices[1].token, expected=(devices[1],), rejected=True, status=400)
        return median((first, second))

    try:
        ready()
        django_ms = replay(proxy.django_address)
        expected, observations = observations, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream)
            assert observations == expected, (observations, expected)
        proxy.disable_route(ROUTES)
        ready()
        request(proxy.django_address, token=devices[1].token, expected=(devices[1],), web=True)
        for uid, quota in counters.items():
            if uid == actor.id:
                quota.verify_total(charges[uid])
            else:
                assert quota.sample().arrival is None
        assert PushDeviceToken.objects.filter(token__startswith=namespace).count() == 3
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} test push TLS requests, {activity.count} charges and activities, matching bouncer deliveries"
        )
        print(f"Median test push notification: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        PushDeviceToken.objects.filter(id__in=[foreign.id, *(item.id for item in devices)]).delete()

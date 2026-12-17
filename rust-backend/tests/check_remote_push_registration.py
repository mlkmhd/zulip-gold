# ruff: noqa: INP001
"""Replay remote registration with synthetic sealed tokens and private server quota."""

from __future__ import annotations

import base64
import hashlib
import json
import uuid
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

import redis
from check_draft_workflow import Actor, Events
from django.conf import settings
from django.utils import timezone
from nacl.encoding import Base64Encoder
from nacl.public import PublicKey, SealedBox
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

MAP = "remote-push-registration-map.conf"
ROUTES = "remote-push-registration-routes.conf"
CONFIG = "ZULIP_RUST_REMOTE_PUSH_REGISTRATION_CONFIG"
PATH = "/api/v1/remotes/push/e2ee/register"
FORM = {"Content-Type": "application/x-www-form-urlencoded", "Accept-Language": "en"}


def exercise(
    proxy: PrivateReadProxy,
    actor: Actor,
    peer: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.devices import b64decode_token_id_base64
    from zilencer.models import RemotePushDevice, RemoteRealm, RemoteZulipServer

    assert settings.TEST_SUITE and settings.ZILENCER_ENABLED
    redis_url = environment["ZULIP_RUST_REDIS_URL"]
    rules = json.loads(environment["ZULIP_RUST_RATE_LIMIT_RULES"])
    assert len(rules) == 1
    window, limit = rules[0]
    keys = settings.PUSH_REGISTRATION_ENCRYPTION_KEYS
    public = next(iter(keys))
    box = SealedBox(PublicKey(public, encoder=Base64Encoder))
    path = proxy.stage / "remote-push-registration.json"
    path.touch(mode=0o600)
    path.write_text(
        json.dumps(
            {
                "bouncer_enabled": settings.ZILENCER_ENABLED,
                "rate_limiting_enabled": True,
                "external_host": settings.EXTERNAL_HOST,
                "keys": keys,
                "redis_url": redis_url,
                "redis_prefix": "",
                "rate_limits": rules,
                "debug_rate_limiting": False,
            }
        )
    )
    listener = {
        key: value for key, value in environment.items() if key != "ZULIP_RUST_WEB_POST_SCHEME"
    }
    listener[CONFIG] = str(path)
    server = RemoteZulipServer.objects.create(
        uuid=uuid.uuid4(), hostname="synthetic-device.invalid", api_key="1" * 64
    )
    other = RemoteZulipServer.objects.create(
        uuid=uuid.uuid4(), hostname="synthetic-foreign.invalid", api_key="2" * 64
    )
    realm = RemoteRealm.objects.create(
        server=server,
        uuid=uuid.uuid4(),
        uuid_owner_secret="synthetic-owner",
        host="synthetic-device.invalid",
        realm_date_created=timezone.now(),
    )
    foreign = RemoteRealm.objects.create(
        server=other,
        uuid=uuid.uuid4(),
        uuid_owner_secret="synthetic-foreign",
        host="synthetic-foreign.invalid",
        realm_date_created=timezone.now(),
    )
    devices = RemotePushDevice.objects.filter(remote_realm__in=[realm, foreign])
    prefix = f"ratelimit:RateLimitedRemoteZulipServer:<{server.uuid}>:api_by_remote_server"
    quota = redis.Redis.from_url(redis_url, socket_timeout=2)
    field = f"{window}:{limit}"
    auth = "Basic " + base64.b64encode(f"{server.uuid}:{server.api_key}".encode()).decode()
    wrong = "Basic " + base64.b64encode(f"{server.uuid}:bad-key".encode()).decode()
    seen: list[object] = []
    charges = 0
    expected_devices: dict[int, tuple[str, str, str | None]] = {}

    def payload(token: str, kind: str, app: str | None, timestamp: int) -> dict[str, str]:
        body = json.dumps(
            {"token": token, "token_kind": kind, "ios_app_id": app, "timestamp": timestamp}
        ).encode()
        return {
            "realm_uuid": str(realm.uuid),
            "token_id": base64.b64encode(hashlib.sha256(token.encode()).digest()[:8]).decode(),
            "bouncer_public_key": public,
            "encrypted_push_registration": box.encrypt(body, encoder=Base64Encoder).decode(),
        }

    def ready(upstream: str) -> None:
        def serving() -> bool:
            response, observed = proxy.observe("POST", settings.EXTERNAL_HOST, FORM, PATH)
            return response[0] == 401 and observed == upstream

        wait_until(serving, timeout=30)

    def attempt(
        upstream: str,
        values: dict[str, str],
        *,
        authorization: str = auth,
        status: int = 200,
        charge: bool = True,
        touch_realm: bool = True,
        store: tuple[str, str, str | None] | None = None,
    ) -> float:
        nonlocal charges
        before_quota = quota.hget(f"{prefix}:gcra", field)
        server.refresh_from_db()
        realm.refresh_from_db()
        before_server = server.last_request_datetime
        before_realm = realm.last_request_datetime
        headers = {**FORM, "Authorization": authorization}
        started = perf_counter()
        response, observed = proxy.observe(
            "POST",
            settings.EXTERNAL_HOST,
            headers,
            f"{PATH}?client=website&extra=1",
            body=urlencode(values),
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], observed) == (status, upstream), (response, observed)
        server.refresh_from_db()
        realm.refresh_from_db()
        foreign.refresh_from_db()
        if charge:
            charges += 1
            assert server.last_request_datetime != before_server
        else:
            assert server.last_request_datetime == before_server
        assert (realm.last_request_datetime != before_realm) == touch_realm
        assert foreign.last_request_datetime is None
        after_quota = quota.hget(f"{prefix}:gcra", field)
        if charge:
            assert after_quota is not None
            assert response[2]["X-RateLimit-Limit"] == str(limit)
            if before_quota is not None:
                assert abs(float(after_quota) - float(before_quota) - window / limit) < 1e-6
        else:
            assert before_quota == after_quota
        if store:
            expected_devices[b64decode_token_id_base64(values["token_id"])] = store
        assert {
            row.token_id: (row.token, row.token_kind, row.ios_app_id) for row in devices.all()
        } == expected_devices
        assert not devices.filter(remote_realm=foreign).exists()
        for user in (actor, peer):
            assert counters[user.id].sample().arrival is None
        activity.assert_empty()
        events.assert_empty()
        body = json.loads(response[1])
        body.pop("retry-after", None)
        if status == 200:
            assert body == {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
        elif status == 429:
            assert body["code"] == "RATE_LIMIT_HIT" and response[2]["Retry-After"] is not None
        seen.append(
            (
                body,
                {
                    name: response[2][name]
                    for name in (
                        "Content-Type",
                        "Content-Language",
                        "Vary",
                        "Cache-Control",
                        "X-RateLimit-Limit",
                    )
                },
            )
        )
        return elapsed

    now = int(time())
    apple = ("0123c0ffee", "apns", "org.example.fixture")
    android = ("synthetic-fcm-registration", "fcm", None)
    registration = payload(*apple, now)

    def replay(upstream: str, fallback: str) -> float:
        samples = [
            attempt(upstream, registration, store=apple),
            attempt(upstream, registration),
            attempt(upstream, payload(*android, now), store=android),
        ]
        attempt(
            fallback,
            {**registration, "realm_uuid": str(foreign.uuid)},
            status=403,
            touch_realm=False,
        )
        attempt(fallback, {**registration, "bouncer_public_key": "unknown"}, status=400)
        attempt(fallback, payload(*apple, now - 25 * 3600), status=400)
        attempt(
            fallback, registration, authorization=wrong, status=401, charge=False, touch_realm=False
        )
        quota.set(f"{prefix}:block", b"1", ex=30)
        try:
            attempt(upstream, registration, status=429, charge=False, touch_realm=False)
        finally:
            quota.delete(f"{prefix}:block")
        return median(samples)

    try:
        ready(proxy.django_address)
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, seen = seen, []
        devices.delete()
        expected_devices.clear()
        quota.delete(f"{prefix}:gcra")
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port)
            ready(f"{upstream} : {proxy.django_address}")
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert seen == reference, (seen, reference)
            proxy.disable_route(ROUTES)
            ready(proxy.django_address)
            attempt(proxy.django_address, registration)
        print(f"{len(reference) + len(seen)} remote registration TLS requests, {charges} charges")
        print(f"Median remote registration: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        quota.delete(f"{prefix}:gcra", f"{prefix}:block")
        devices.delete()
        realm.delete()
        foreign.delete()
        server.delete()
        other.delete()

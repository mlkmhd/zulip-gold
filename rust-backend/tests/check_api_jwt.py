# ruff: noqa: INP001
"""Compare the API-key exchange with synthetic realm JWT keys and users."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

import jwt
from check_draft_workflow import Actor, Events
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_API_JWT_CONFIG"
MAP = "api-jwt-map.conf"
ROUTES = "api-jwt-routes.conf"
PATH = "/api/v1/jwt/fetch_api_key"
FORM = {"Content-Type": "application/x-www-form-urlencoded", "Accept-Language": "en"}
KEY = "only-a-private-jwt-fixture-key-no-production-credentials"
SETTINGS = {"zulip": {"key": KEY, "algorithms": ["HS256"]}}


def jwt_environment(stage: Path) -> dict[str, str]:
    path = stage / "api-jwt-config.json"
    path.touch(mode=0o600)
    path.write_text(
        json.dumps(
            {
                "dummy_backend_enabled": "zproject.backends.ZulipDummyBackend"
                in settings.AUTHENTICATION_BACKENDS,
                "custom_authentication_wrapper": settings.CUSTOM_AUTHENTICATION_WRAPPER_FUNCTION
                is not None,
                "send_login_emails": False,
                "keys": SETTINGS,
            }
        )
    )
    return {CONFIG: str(path)}


def exercise(
    proxy: PrivateReadProxy,
    actor: Actor,
    peer: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.models.clients import get_client

    client = get_client("website")
    expected: list[object] = []
    listener = {
        key: value for key, value in environment.items() if key != "ZULIP_RUST_WEB_POST_SCHEME"
    }

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", actor.host, FORM, PATH)[0]
            consecutive = consecutive + 1 if status == 400 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        *,
        secret: str = KEY,
        expired: bool = False,
        include_profile: bool = False,
        status: int = 200,
    ) -> float:
        stamp = int(time())
        token = jwt.encode(
            {
                "email": actor.user.delivery_email,
                "iat": stamp - 120,
                "exp": stamp - 60 if expired else stamp + 300,
            },
            secret,
            algorithm="HS256",
        )
        path = f"{PATH}?client=website&extra=1"
        form = {"token": token}
        if include_profile:
            form["include_profile"] = "true"
        start = perf_counter()
        response, reported = proxy.observe("POST", actor.host, FORM, path, body=urlencode(form))
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], reported) == (status, upstream), (response[0], reported)
        body = json.loads(response[1])
        payload_user = body.pop("user", None)
        if status == 200:
            assert body.get("api_key") == actor.user.api_key
            body = {**body, "api_key": "matched private fixture key"}
            assert body == {
                "result": "success",
                "msg": "",
                "email": actor.user.delivery_email,
                "api_key": "matched private fixture key",
                "ignored_parameters_unsupported": ["extra"],
            }
            assert (payload_user is not None) == include_profile
            activity.expect(
                user_id=actor.id, client_id=client.id, query=PATH, since=stamp, label=path
            )
        else:
            assert body["msg"] == "Bad JSON web token"
        expected.append(
            (
                body,
                payload_user,
                {
                    name: response[2][name]
                    for name in ("Vary", "Cache-Control", "Content-Type", "Content-Language")
                },
            )
        )
        for counter in counters.values():
            assert counter.sample().arrival is None
        events.assert_empty()
        activity.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        samples = [request(upstream), request(upstream)]
        request(fallback, secret=KEY + "-invalid", status=400)
        request(fallback, expired=True, status=400)
        request(fallback, include_profile=True)
        return median(samples)

    ready()
    django_ms = replay(proxy.django_address, proxy.django_address)
    reference, expected = expected, []
    with rust_http_service(listener) as port:
        upstream = f"127.0.0.1:{port}"
        proxy.enable_routes((ROUTES,), port)
        ready()
        rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
        assert reference == expected, [
            (index, django[2], rust[2], django[1] == rust[1])
            for index, (django, rust) in enumerate(zip(reference, expected, strict=True))
            if django != rust
        ]
    policy_path = Path(listener[CONFIG])
    policy = json.loads(policy_path.read_text())
    for disabled in ({"custom_authentication_wrapper": True}, {"dummy_backend_enabled": False}):
        policy_path.write_text(json.dumps({**policy, **disabled}))
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port)
            ready()
            request(f"{upstream} : {proxy.django_address}")
            assert expected[-1] == reference[0]
    proxy.disable_route(ROUTES)
    ready()
    request(proxy.django_address)
    assert counters[peer.id].sample().arrival is None
    print(
        f"{proxy.requests} JWT exchange TLS requests, {activity.count} successful activities and no API quota charges"
    )
    print(f"Median API key exchange: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")

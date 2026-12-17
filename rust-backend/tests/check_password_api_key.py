# ruff: noqa: INP001
"""Rehearse API-key exchange with synthetic passwords and Redis authentication history."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

import redis
from check_draft_workflow import Actor, Events
from django.conf import settings
from django.contrib.auth.hashers import Argon2PasswordHasher
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_PASSWORD_API_KEY_CONFIG"
MAP = "password-api-key-map.conf"
ROUTES = "password-api-key-routes.conf"
PATH = "/api/v1/fetch_api_key"
FORM = {"Content-Type": "application/x-www-form-urlencoded", "Accept-Language": "en"}
PASSWORD = "Only a synthetic login fixture g82*YtL-93"


def exercise(
    proxy: PrivateReadProxy,
    actor: Actor,
    peer: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.cache import cache_delete, user_profile_by_id_cache_key
    from zerver.models import UserProfile
    from zerver.models.clients import get_client

    profile = UserProfile.objects.filter(id=actor.id)
    original = profile.values_list("password", flat=True).get()
    hasher = Argon2PasswordHasher()
    changed_password = hasher.encode(PASSWORD, hasher.salt())
    key = user_profile_by_id_cache_key(actor.id)
    client = get_client("website")
    auth_redis = redis.Redis.from_url(environment["ZULIP_RUST_REDIS_URL"], socket_timeout=2)
    rules = json.loads(environment["ZULIP_RUST_RATE_LIMIT_RULES"])
    assert len(rules) == 1
    window, quota = rules[0]
    email = actor.user.delivery_email
    auth_key = f"ratelimit:RateLimitedAuthenticationByUsername:{email}"
    seen: list[object] = []
    path = proxy.stage / "password-api-key.json"
    path.touch(mode=0o600)
    path.write_text(
        json.dumps(
            {
                "email_authentication": "zproject.backends.EmailAuthBackend"
                in settings.AUTHENTICATION_BACKENDS,
                "ldap_authentication": "zproject.backends.ZulipLDAPAuthBackend"
                in settings.AUTHENTICATION_BACKENDS,
                "custom_authentication_wrapper": settings.CUSTOM_AUTHENTICATION_WRAPPER_FUNCTION
                is not None,
                "default_argon2_hasher": True,
                "rate_limit_authenticate": True,
                "rate_limiting": True,
                "send_login_emails": False,
                "rules": rules,
            }
        )
    )
    listener = {
        name: value for name, value in environment.items() if name != "ZULIP_RUST_WEB_POST_SCHEME"
    }
    listener[CONFIG] = str(path)
    attempt_count = 0

    def ready(expected: str) -> None:
        def serving() -> bool:
            response, observed = proxy.observe("POST", actor.host, FORM, PATH)
            return response[0] == 400 and observed == expected

        wait_until(serving, timeout=30)

    def request(upstream: str, password: str, status: int = 200) -> float:
        nonlocal attempt_count
        target = f"{PATH}?client=website&extra=1"
        since = int(time())
        begin = perf_counter()
        response, observed = proxy.observe(
            "POST",
            actor.host,
            FORM,
            target,
            body=urlencode({"username": email, "password": password}),
        )
        elapsed = (perf_counter() - begin) * 1000
        attempt_count += 1
        assert (response[0], observed) == (status, upstream), (response[0], observed)
        body = json.loads(response[1])
        if status == 200:
            assert body.pop("api_key", None) == actor.user.api_key
            assert body == {
                "result": "success",
                "msg": "",
                "email": email,
                "user_id": actor.id,
                "ignored_parameters_unsupported": ["extra"],
            }
            assert not auth_redis.exists(f"{auth_key}:gcra", f"{auth_key}:block")
            activity.expect(
                user_id=actor.id, client_id=client.id, query=PATH, since=since, label=PATH
            )
        elif status == 401:
            assert body["code"] == "AUTHENTICATION_FAILED"
            assert auth_redis.hget(f"{auth_key}:gcra", f"{window}:{quota}") is not None
        else:
            assert body["code"] == "RATE_LIMIT_HIT" and body.pop("retry-after") > 0
            assert response[2]["Retry-After"] is not None
        assert profile.values_list("password", flat=True).get() == changed_password
        assert counters[actor.id].sample().arrival is None
        assert counters[peer.id].sample().arrival is None
        events.assert_empty()
        activity.assert_empty()
        seen.append(
            (
                body,
                {
                    key: response[2][key]
                    for key in (
                        "Content-Type",
                        "Content-Language",
                        "Cache-Control",
                        "Vary",
                        "WWW-Authenticate",
                        "X-RateLimit-Limit",
                        "X-RateLimit-Remaining",
                    )
                },
            )
        )
        return elapsed

    def replay(upstream: str) -> float:
        request(upstream, "deliberately wrong", status=401)
        timing = [request(upstream, PASSWORD)]
        auth_redis.set(f"{auth_key}:block", b"1", ex=30)
        try:
            request(upstream, PASSWORD, status=429)
        finally:
            auth_redis.delete(f"{auth_key}:block")
        timing.append(request(upstream, PASSWORD))
        return median(timing)

    try:
        profile.update(password=changed_password)
        cache_delete(key)
        ready(proxy.django_address)
        django_ms = replay(proxy.django_address)
        reference, seen = seen, []
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port)
            ready(f"{upstream} : {proxy.django_address}")
            rust_ms = replay(upstream)
            assert seen == reference, [
                (i, django[1], rust[1], django[0].get("code"), rust[0].get("code"))
                for i, (django, rust) in enumerate(zip(reference, seen, strict=True))
                if django != rust
            ]
            proxy.disable_route(ROUTES)
            ready(proxy.django_address)
            request(proxy.django_address, PASSWORD)
        print(
            f"{attempt_count} password exchanges, {activity.count} activities, no per-user API charges"
        )
        print(f"Median password API key exchange: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        auth_redis.delete(f"{auth_key}:block", f"{auth_key}:gcra")
        profile.update(password=original)
        cache_delete(key)

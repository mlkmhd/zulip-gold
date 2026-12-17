# ruff: noqa: INP001
"""Compare password reauthentication for an existing signed web session."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

import redis
from check_draft_workflow import Actor, Events
from check_draft_workflow import actor as signed_actor
from check_password_api_key import CONFIG, FORM, PASSWORD
from django.conf import settings
from django.contrib.auth.hashers import Argon2PasswordHasher
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

MAP = "session-api-key-map.conf"
ROUTES = "session-api-key-routes.conf"
PATH = "/json/fetch_api_key"


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    peer: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.cache import cache_delete, user_profile_by_id_cache_key
    from zerver.models import UserProfile
    from zerver.models.clients import get_client

    profile = UserProfile.objects.filter(id=admin.id)
    original = profile.values("password", "last_login").get()
    hasher = Argon2PasswordHasher()
    encoded = hasher.encode(PASSWORD, hasher.salt())
    cache_key = user_profile_by_id_cache_key(admin.id)
    client = get_client("website")
    redis_client = redis.Redis.from_url(environment["ZULIP_RUST_REDIS_URL"], socket_timeout=2)
    rules = json.loads(environment["ZULIP_RUST_RATE_LIMIT_RULES"])
    assert len(rules) == 1
    window, limit = rules[0]
    email = admin.user.delivery_email
    auth_key = f"ratelimit:RateLimitedAuthenticationByUsername:{email}"
    auth_bucket, auth_block = f"{auth_key}:gcra", f"{auth_key}:block"
    auth_field = f"{window}:{limit}"
    counter = counters[admin.id]
    policy = proxy.stage / "session-api-key.json"
    policy.touch(mode=0o600)
    policy.write_text(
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
    listener = {**environment, CONFIG: str(policy)}
    attempt_count = 0

    def ready(signed: Actor, expected: str) -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            response, actual = proxy.observe(
                "POST",
                signed.host,
                {**signed.web, **FORM, "X-CSRFToken": "wrong"},
                PATH,
                body=urlencode({"password": PASSWORD}),
            )
            consecutive = consecutive + 1 if (response[0], actual) == (403, expected) else 0
            return consecutive >= 3

        wait_until(serving, timeout=30)

    def request(signed: Actor, upstream: str, password: str, status: int) -> tuple[float, object]:
        nonlocal attempt_count
        target = f"{PATH}?client=website&extra=1"
        before = counter.sample()
        since = int(time())
        begin = perf_counter()
        response, observed = proxy.observe(
            "POST",
            signed.host,
            {**signed.web, **FORM},
            target,
            body=urlencode({"password": password}),
        )
        elapsed = (perf_counter() - begin) * 1000
        assert (response[0], observed) == (status, upstream), (response[0], observed)
        counter.record_allowed(before, response, target, status=status, check_headers=False)
        attempt_count += 1
        assert response[2]["X-RateLimit-Limit"] == str(limit)
        assert response[2]["X-RateLimit-Remaining"] == str(
            0 if status == 429 else limit - attempt_count
        )
        assert response[2]["X-RateLimit-Reset"] is not None
        body = json.loads(response[1])
        if status == 200:
            assert body.pop("api_key", None) == admin.user.api_key
            assert body == {
                "result": "success",
                "msg": "",
                "email": email,
                "ignored_parameters_unsupported": ["extra"],
            }
            assert not redis_client.exists(auth_block, auth_bucket)
        elif status == 400:
            assert body["msg"] == "Password is incorrect."
            assert redis_client.hget(auth_bucket, auth_field) is not None
        else:
            assert body["code"] == "RATE_LIMIT_HIT" and body.pop("retry-after") > 0
            assert response[2]["Retry-After"] is not None
        activity.expect(
            user_id=admin.id,
            client_id=client.id,
            query="json_fetch_api_key",
            since=since,
            label=PATH,
        )
        assert profile.values("password", "last_login").get() == {**original, "password": encoded}
        assert counters[peer.id].sample().arrival is None
        activity.assert_empty()
        events.assert_empty()
        return elapsed, (
            body,
            {
                key: response[2][key]
                for key in (
                    "Content-Type",
                    "Content-Language",
                    "Cache-Control",
                    "Vary",
                    "WWW-Authenticate",
                )
            },
        )

    def replay(signed: Actor, upstream: str) -> tuple[float, list[object]]:
        redis_client.delete(auth_bucket, auth_block)
        wrong_ms, wrong = request(signed, upstream, "incorrect synthetic password", 400)
        good_ms, good = request(signed, upstream, PASSWORD, 200)
        redis_client.set(auth_block, "60", ex=60)
        try:
            _, blocked = request(signed, upstream, PASSWORD, 429)
        finally:
            redis_client.delete(auth_block)
        return median((wrong_ms, good_ms)), [wrong, good, blocked]

    try:
        profile.update(password=encoded)
        cache_delete(cache_key)
        with signed_actor(profile.get()) as signed:
            ready(signed, proxy.django_address)
            django_ms, reference = replay(signed, proxy.django_address)
            with rust_http_service(listener) as port:
                rust = f"127.0.0.1:{port}"
                proxy.enable_routes((ROUTES,), port)
                ready(signed, rust)
                rust_ms, actual = replay(signed, rust)
                assert actual == reference, [
                    (a, r) for a, r in zip(actual, reference, strict=True) if a != r
                ]
                proxy.disable_route(ROUTES)
                ready(signed, proxy.django_address)
                request(signed, proxy.django_address, PASSWORD, 200)
        counter.verify_total(attempt_count)
        print(
            f"{attempt_count} signed API key requests with one activity and one user quota charge each"
        )
        print(
            f"Median signed password verification: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms"
        )
    finally:
        redis_client.delete(auth_block, auth_bucket)
        profile.update(password=original["password"])
        cache_delete(cache_key)

# ruff: noqa: INP001
"""Replay development key exchange and verify the resulting session with Django."""

from __future__ import annotations

import json
import re
from importlib import import_module
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from check_user_settings_writes import CACHE_FLAG
from django.conf import settings
from django.contrib.sessions.models import Session
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_DEV_API_KEY_CONFIG"
MAP = "dev-api-key-map.conf"
ROUTES = "dev-api-key-routes.conf"
PATH = "/api/v1/dev_fetch_api_key"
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
    from zerver.lib.cache import cache_delete, cache_get, user_profile_by_id_cache_key
    from zerver.models import UserProfile
    from zerver.models.clients import get_client
    from zerver.models.users import get_user_profile_by_id

    profile = UserProfile.objects.filter(id=actor.id)
    initial_last_login = profile.values_list("last_login", flat=True).get()
    original = set(Session.objects.values_list("session_key", flat=True))
    backend = import_module(settings.SESSION_ENGINE).SessionStore
    cookie_name = settings.SESSION_COOKIE_NAME
    csrf_name = settings.CSRF_COOKIE_NAME
    age = settings.SESSION_COOKIE_AGE
    cache_key = user_profile_by_id_cache_key(actor.id)
    client = get_client("website")
    config = proxy.stage / "dev-api-key.json"
    config.touch(mode=0o600)
    config.write_text(
        json.dumps(
            {
                "development": settings.DEVELOPMENT,
                "production": settings.PRODUCTION,
                "dev_auth_backend": "zproject.backends.DevAuthBackend"
                in settings.AUTHENTICATION_BACKENDS,
                "custom_authentication_wrapper": settings.CUSTOM_AUTHENTICATION_WRAPPER_FUNCTION
                is not None,
                "two_factor_authentication": False,
                "send_login_emails": False,
                "compatible_cookies": (
                    settings.SESSION_COOKIE_SAMESITE == settings.CSRF_COOKIE_SAMESITE == "Lax"
                    and settings.SESSION_COOKIE_PATH == settings.CSRF_COOKIE_PATH == "/"
                    and settings.SESSION_COOKIE_DOMAIN is None
                    and settings.CSRF_COOKIE_DOMAIN is None
                    and settings.SESSION_COOKIE_HTTPONLY
                    and settings.CSRF_COOKIE_HTTPONLY
                    and not settings.CSRF_USE_SESSIONS
                    and settings.CSRF_COOKIE_AGE == 31_449_600
                    and cookie_name.startswith("__") == settings.SESSION_COOKIE_SECURE
                    and csrf_name.startswith("__") == settings.CSRF_COOKIE_SECURE
                ),
                "session_engine": settings.SESSION_ENGINE,
                "session_age": age,
                "cache_manifest": environment[CACHE_FLAG],
            }
        )
    )
    listener = {
        key: value for key, value in environment.items() if key != "ZULIP_RUST_WEB_POST_SCHEME"
    }
    listener[CONFIG] = str(config)
    observations: list[object] = []

    def ready(upstream: str) -> None:
        def serving() -> bool:
            response, observed = proxy.observe("POST", actor.host, FORM, PATH)
            return response[0] == 400 and observed == upstream

        wait_until(serving, timeout=30)

    def expect_session(upstream: str) -> tuple[str, float]:
        get_user_profile_by_id(actor.id)
        assert cache_get(cache_key) is not None
        arrivals = {key: counter.sample().arrival for key, counter in counters.items()}
        started = time()
        begin = perf_counter()
        response, observed = proxy.observe(
            "POST",
            actor.host,
            FORM,
            f"{PATH}?client=website&extra=1",
            body=urlencode({"username": actor.user.delivery_email}),
        )
        elapsed = (perf_counter() - begin) * 1000
        assert (response[0], observed) == (200, upstream), (response[0], observed)
        body = json.loads(response[1])
        assert body.pop("api_key", None) == actor.user.api_key
        assert body == {
            "result": "success",
            "msg": "",
            "email": actor.user.delivery_email,
            "user_id": actor.id,
            "ignored_parameters_unsupported": ["extra"],
        }
        cookies = response[2]["Set-Cookie"]
        assert cookies is not None
        session = re.search(rf"\b{re.escape(cookie_name)}=([a-z0-9]{{32}})\b", cookies)
        csrf = re.search(rf"\b{re.escape(csrf_name)}=([a-zA-Z0-9]{{32}})\b", cookies)
        assert session is not None and csrf is not None
        assert cookies.count("HttpOnly") == 2
        assert cookies.count("SameSite=Lax") == 2
        assert cookies.count("Path=/") == 2
        assert f"Max-Age={age}" in cookies
        saved = Session.objects.get(session_key=session[1])
        assert abs(saved.expire_date.timestamp() - started - age) < 3
        assert backend().decode(saved.session_data) == {
            "_auth_user_id": str(actor.id),
            "_auth_user_backend": "zproject.backends.ZulipDummyBackend",
            "_auth_user_hash": actor.user.get_session_auth_hash(),
        }
        assert profile.values_list("last_login", flat=True).get().timestamp() >= started
        assert cache_get(cache_key) is None
        activity.expect(
            user_id=actor.id, client_id=client.id, query=PATH, since=int(started), label=PATH
        )
        events.assert_empty()
        activity.assert_empty()
        assert {key: counter.sample().arrival for key, counter in counters.items()} == arrivals
        observations.append(
            (
                body,
                {
                    key: response[2][key]
                    for key in (
                        "Content-Type",
                        "Content-Language",
                        "Vary",
                        "Cache-Control",
                    )
                },
            )
        )
        return session[1], elapsed

    def reset() -> None:
        Session.objects.exclude(session_key__in=original).delete()
        profile.update(last_login=initial_last_login)
        cache_delete(cache_key)

    try:
        ready(proxy.django_address)
        _, django_ms = expect_session(proxy.django_address)
        reference, observations = observations, []
        reset()
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port)
            ready(f"{upstream} : {proxy.django_address}")
            native_session, rust_ms = expect_session(upstream)
            assert observations == reference, (observations, reference)
            started = int(time())
            browser = {**FORM, "Cookie": f"{cookie_name}={native_session}"}
            response, observed = proxy.observe(
                "GET", actor.host, browser, "/json/users/me?client=website"
            )
            assert (response[0], observed) == (200, proxy.django_address)
            browser_data = json.loads(response[1])
            assert browser_data["user_id"] == actor.id
            activity.expect(
                user_id=actor.id,
                client_id=client.id,
                query="get_profile_backend",
                since=started,
                label="Django reading a native session",
            )
            proxy.disable_route(ROUTES)
            ready(proxy.django_address)
            expect_session(proxy.django_address)
        print(
            "Development API-key exchange created an authenticated Django session and CSRF cookie"
        )
        print(f"Development exchange over TLS: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        reset()

import os
from collections.abc import Iterator
from contextlib import contextmanager
from http.cookies import SimpleCookie
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import skipUnless

import orjson
from django.conf import settings
from django.contrib.sessions.models import Session
from django.core.cache import caches
from django.test import Client

from zerver.lib.safe_session_cached_db import SessionStore
from zerver.lib.test_classes import ZulipTransactionTestCase
from zerver.lib.test_rust_http import request_test_http, rust_http_service
from zerver.models import UserProfile


@skipUnless(
    os.environ.get("ZULIP_RUST_HTTP_BIN") and os.environ.get("ZULIP_RUST_TEST_MEMCACHED_ADDRESS"),
    "Rust listener and test Memcached are required for logout parity",
)
class RustLocalizedLogoutTest(ZulipTransactionTestCase):
    @contextmanager
    def logout_client(self, user: UserProfile) -> Iterator[tuple[Client, SessionStore, str]]:
        client = Client(enforce_csrf_checks=True)
        client.force_login(user, backend="zproject.backends.EmailAuthBackend")
        key = client.cookies[settings.SESSION_COOKIE_NAME].value
        store = SessionStore(session_key=key)
        try:
            form = client.get("/accounts/go/", secure=True, headers={"Host": user.realm.host})
            self.assertEqual(form.status_code, 200)
            token = form.cookies[settings.CSRF_COOKIE_NAME].value
            yield client, store, token
        finally:
            store.delete()

    def test_localized_logout_matches_django_and_evicts_the_session(self) -> None:
        address = os.environ["ZULIP_RUST_TEST_MEMCACHED_ADDRESS"]
        alias = "rust_logout"
        secret = "localized-logout-test-signing-key"
        user = self.example_user("hamlet")
        self.addCleanup(UserProfile.objects.filter(id=user.id).update, last_login=user.last_login)
        host = user.realm.host
        headers = {"Origin": f"https://{host}", "Accept-Language": "de"}
        cache_settings = {
            **settings.CACHES,
            alias: {
                "BACKEND": "django_bmemcached.memcached.BMemcached",
                "LOCATION": address,
                "KEY_PREFIX": "rust-localized-logout-test",
            },
        }
        with (
            TemporaryDirectory() as directory,
            self.settings(
                SECRET_KEY=secret,
                EXTERNAL_URI_SCHEME="https://",
                SESSION_COOKIE_NAME="__Host-test-session",
                SESSION_COOKIE_SECURE=True,
                SESSION_ENGINE="zerver.lib.safe_session_cached_db",
                CSRF_COOKIE_SECURE=True,
                SESSION_CACHE_ALIAS=alias,
                CACHES=cache_settings,
            ),
        ):
            cache = caches[alias]
            prefix = cache.make_key(SessionStore.cache_key_prefix).removesuffix(
                SessionStore.cache_key_prefix
            )
            key_file = Path(directory) / "signing-key"
            key_file.write_text(secret, encoding="utf-8")
            key_file.chmod(0o600)
            manifest = Path(directory) / "cache.json"
            manifest.write_bytes(
                orjson.dumps(
                    {"address": address, "key_prefixes": [prefix], "cross_realm_bot_emails": []}
                )
            )
            with rust_http_service(
                {
                    "ZULIP_RUST_LOGOUT_HOST": host,
                    "ZULIP_RUST_LOGOUT_REALM": user.realm.subdomain,
                    "ZULIP_RUST_LOGOUT_LOGIN_PATH": settings.LOGIN_URL,
                    "ZULIP_RUST_LOGOUT_LANGUAGES": "fr,pt-br",
                    "ZULIP_RUST_LOGOUT_CACHE_MANIFEST": str(manifest),
                    "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(key_file),
                    "ZULIP_RUST_DJANGO_AUTH_BACKENDS": '["zproject.backends.EmailAuthBackend"]',
                    "ZULIP_RUST_SESSION_COOKIE_NAME": settings.SESSION_COOKIE_NAME,
                    "ZULIP_RUST_CSRF_COOKIE_NAME": settings.CSRF_COOKIE_NAME,
                }
            ) as port:
                for prefix, language in (("", "de"), ("/fr", "fr"), ("/pt-br", "pt-br")):
                    path = f"{prefix}/accounts/logout/"
                    with self.subTest(path=path):
                        with self.logout_client(user) as (client, store, token):
                            key, cache_key = store.session_key, store.cache_key
                            django = client.post(
                                path,
                                {"csrfmiddlewaretoken": token},
                                secure=True,
                                headers={**headers, "Host": host},
                            )
                            self.assertEqual(django.status_code, 302)
                            self.assertEqual(django.headers["Content-Language"], language)
                            self.assertFalse(Session.objects.filter(session_key=key).exists())
                            self.assertIsNone(cache.get(cache_key))

                        with self.logout_client(user) as (_, store, token):
                            key, cache_key = store.session_key, store.cache_key
                            self.assertTrue(Session.objects.filter(session_key=key).exists())
                            self.assertIsNotNone(cache.get(cache_key))
                            rust_headers = {
                                **headers,
                                "Cookie": f"{settings.SESSION_COOKIE_NAME}={key}; "
                                f"{settings.CSRF_COOKIE_NAME}={token}",
                                "Content-Type": "application/x-www-form-urlencoded",
                            }
                            for fallback_path, body in (
                                (path, "csrfmiddlewaretoken=invalid"),
                                (f"{path}?next=/", f"csrfmiddlewaretoken={token}"),
                                ("/de/accounts/logout/", f"csrfmiddlewaretoken={token}"),
                            ):
                                status, _, rejected_headers, _ = request_test_http(
                                    port,
                                    "POST",
                                    host,
                                    rust_headers,
                                    fallback_path,
                                    body=body,
                                    extra_response_headers=("X-Accel-Redirect",),
                                )
                                self.assertEqual(status, 501)
                                self.assertEqual(
                                    rejected_headers["X-Accel-Redirect"], "@zulip_django_logout"
                                )
                                self.assertTrue(Session.objects.filter(session_key=key).exists())
                                self.assertIsNotNone(cache.get(cache_key))

                            status, body, returned_headers, _ = request_test_http(
                                port,
                                "POST",
                                host,
                                rust_headers,
                                path,
                                body=f"csrfmiddlewaretoken={token}",
                            )
                            self.assertEqual(status, django.status_code)
                            self.assertEqual(body, django.content)
                            for name in ("Location", "Content-Type", "Content-Language", "Vary"):
                                self.assertEqual(returned_headers[name], django.headers[name], name)
                            raw_cookie = returned_headers["Set-Cookie"]
                            assert raw_cookie is not None
                            self.assertEqual(
                                SimpleCookie(raw_cookie).output(), django.cookies.output()
                            )
                            self.assertFalse(Session.objects.filter(session_key=key).exists())
                            self.assertIsNone(cache.get(cache_key))

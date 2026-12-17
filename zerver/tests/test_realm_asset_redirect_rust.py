import os
from base64 import b64encode
from contextlib import nullcontext
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit

import orjson
from django.conf import settings
from django.contrib.sessions.backends.db import SessionStore
from django.test import LiveServerTestCase, override_settings

from zerver.lib.test_classes import ZulipTransactionTestCase
from zerver.lib.test_rust_http import request_test_http, rust_http_service
from zerver.models import Realm

DEFAULT_ICON = "/static/آیکن.png?version=0#top"
DEFAULT_LOGO = "https://example.test/لوگو.svg?version=0#top"


class RealmAssetRedirectRustTest(ZulipTransactionTestCase, LiveServerTestCase):
    @override_settings(
        ENABLE_GRAVATAR=False, DEFAULT_AVATAR_URI=DEFAULT_ICON, DEFAULT_LOGO_URI=DEFAULT_LOGO
    )
    def test_icon_and_logo_redirects(self) -> None:
        user = self.example_user("hamlet")
        realm = user.realm
        django_port = urlsplit(self.live_server_url).port
        assert django_port is not None
        token = b64encode(f"{user.delivery_email}:{user.api_key}".encode()).decode()
        api_headers = {"Authorization": f"Basic {token}"}
        session = SessionStore()
        session.update(
            {
                "_auth_user_id": str(user.id),
                "_auth_user_backend": "zproject.backends.DevAuthBackend",
                "_auth_user_hash": user.get_session_auth_hash(),
            }
        )
        session.create()
        self.addCleanup(session.delete)
        web_headers = {"Cookie": f"{settings.SESSION_COOKIE_NAME}={session.session_key}"}

        with TemporaryDirectory() as directory:
            secret = Path(directory) / "secret"
            secret.touch(mode=0o600)
            secret.write_text(settings.SECRET_KEY)
            policy_path = Path(directory) / "assets.json"
            policy = {
                "enable_gravatar": False,
                "default_icon_url": DEFAULT_ICON,
                "default_logo_url": DEFAULT_LOGO,
                "public_upload_base": "/user_avatars/",
            }
            policy_path.write_bytes(orjson.dumps(policy))
            environment = {
                "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(secret),
                "ZULIP_RUST_DJANGO_AUTH_BACKENDS": orjson.dumps(
                    settings.AUTHENTICATION_BACKENDS
                ).decode(),
                "ZULIP_RUST_SESSION_COOKIE_NAME": settings.SESSION_COOKIE_NAME,
                "ZULIP_RUST_CSRF_COOKIE_NAME": settings.CSRF_COOKIE_NAME,
            }
            service = (
                rust_http_service(
                    {**environment, "ZULIP_RUST_REALM_ASSET_POLICY": str(policy_path)}
                )
                if os.environ.get("ZULIP_RUST_HTTP_BIN")
                else nullcontext(None)
            )
            with service as rust_port:
                for prefix, headers in (("/api/v1", api_headers), ("/json", web_headers)):
                    for asset, status in (
                        ("icon?x=1&x=%2f+y", 302),
                        ("logo?night=false&x=1&x=2", 302),
                        ("logo?night=false&night=true", 302),
                        ("logo", 400),
                        ("logo?night=maybe", 400),
                        ("logo?night=1", 400),
                    ):
                        for method in ("GET", "HEAD"):
                            path = f"{prefix}/realm/{asset}"
                            with self.subTest(path=path, method=method):
                                django = request_test_http(
                                    django_port, method, realm.host, headers, path
                                )
                                self.assertEqual(django[0], status, django[1])
                                if rust_port is not None:
                                    rust = request_test_http(
                                        rust_port, method, realm.host, headers, path
                                    )
                                    self.assertEqual((rust[0], rust[2]), (django[0], django[2]))
                                    if method == "GET" and status == 400:
                                        self.assertEqual(
                                            orjson.loads(rust[1]), orjson.loads(django[1])
                                        )
                                    else:
                                        self.assertEqual(rust[1], django[1])
                    path = f"{prefix}/realm/icon"
                    django = request_test_http(django_port, "GET", realm.host, {}, path)
                    self.assertEqual(django[0], 401)
                    self.assertIsNone(django[2]["Location"])
                    if rust_port is not None:
                        rust = request_test_http(rust_port, "GET", realm.host, {}, path)
                        self.assertEqual((rust[0], rust[2]), (django[0], django[2]))
                        self.assertEqual(orjson.loads(rust[1]), orjson.loads(django[1]))

                realm.icon_source = Realm.ICON_UPLOADED
                realm.icon_version = 11
                realm.logo_source = Realm.LOGO_UPLOADED
                realm.logo_version = 12
                realm.night_logo_source = Realm.LOGO_UPLOADED
                realm.night_logo_version = 13
                realm.plan_type = Realm.PLAN_TYPE_SELF_HOSTED
                realm.save()
                for asset, location in (
                    ("icon", f"{realm.id}/realm/icon.png?version=11"),
                    ("logo?night=false", f"{realm.id}/realm/logo.png?version=12&night=false"),
                    ("logo?night=true", f"{realm.id}/realm/night_logo.png?version=13&night=true"),
                ):
                    path = f"/api/v1/realm/{asset}"
                    expected = f"/user_avatars/{location}"
                    django = request_test_http(django_port, "GET", realm.host, api_headers, path)
                    self.assertEqual(django[2]["Location"], expected)
                    if rust_port is not None:
                        rust = request_test_http(rust_port, "GET", realm.host, api_headers, path)
                        self.assertEqual(rust[:3], django[:3])

                realm.plan_type = Realm.PLAN_TYPE_LIMITED
                realm.save(update_fields=["plan_type"])
                path = "/json/realm/logo?night=true"
                django = request_test_http(django_port, "GET", realm.host, web_headers, path)
                self.assertEqual(django[0], 302)
                self.assertNotIn("/user_avatars/", django[2]["Location"] or "")
                if rust_port is not None:
                    rust = request_test_http(rust_port, "GET", realm.host, web_headers, path)
                    self.assertEqual(rust[:3], django[:3])

            if rust_port is not None:
                with rust_http_service(environment) as disabled_port:
                    for path in ("/api/v1/realm/icon", "/json/realm/logo?night=true"):
                        self.assertEqual(
                            request_test_http(disabled_port, "GET", realm.host, api_headers, path)[
                                0
                            ],
                            404,
                        )

            realm.icon_source = Realm.ICON_FROM_GRAVATAR
            realm.save(update_fields=["icon_source"])
            policy_path.write_bytes(orjson.dumps({**policy, "enable_gravatar": True}))
            service = (
                rust_http_service(
                    {**environment, "ZULIP_RUST_REALM_ASSET_POLICY": str(policy_path)}
                )
                if rust_port is not None
                else nullcontext(None)
            )
            with self.settings(ENABLE_GRAVATAR=True), service as gravatar_port:
                path = "/json/realm/icon?size=64"
                django = request_test_http(django_port, "GET", realm.host, web_headers, path)
                self.assertEqual(django[0], 302)
                self.assertTrue(
                    (django[2]["Location"] or "").startswith("https://secure.gravatar.com/avatar/")
                )
                if gravatar_port is not None:
                    rust = request_test_http(gravatar_port, "GET", realm.host, web_headers, path)
                    self.assertEqual(rust[:3], django[:3])

import os
from pathlib import Path
from tempfile import TemporaryDirectory
from types import ModuleType
from unittest import skipUnless

from django.conf import settings
from django.test import Client
from django.urls import get_resolver
from django.utils.translation import gettext, override

from zerver.lib.test_classes import ZulipTransactionTestCase
from zerver.lib.test_rust_http import request_test_http, rust_http_service


@skipUnless(os.environ.get("ZULIP_RUST_HTTP_BIN"), "Rust listener required for notice parity")
class RustDeactivationNoticeTest(ZulipTransactionTestCase):
    def test_notice_redirect_matches_django_for_configured_languages(self) -> None:
        realm = self.example_user("hamlet").realm
        host = realm.host
        headers = {"Accept-Language": "de"}
        deployed_urlconf = ModuleType("test_deployed_deactivation_urls")
        # Keep the real localized URL resolver, with the development login override removed.
        deployed_urlconf.__dict__["urlpatterns"] = [
            pattern
            for pattern in get_resolver().url_patterns
            if str(pattern.pattern) != "devlogin/"
        ]
        with TemporaryDirectory() as directory:
            key_file = Path(directory) / "signing-key"
            key_file.write_text("deactivation-notice-test-signing-key", encoding="utf-8")
            key_file.chmod(0o600)
            for urlconf, login_path in (
                (settings.ROOT_URLCONF, "/devlogin/"),
                (deployed_urlconf, "/login/"),
            ):
                with (
                    self.settings(ROOT_URLCONF=urlconf),
                    rust_http_service(
                        {
                            "ZULIP_RUST_BROWSER_REDIRECT_ORIGIN_WITHOUT_2FA": f"https://{host}",
                            "ZULIP_RUST_BROWSER_REDIRECT_REALM": realm.subdomain,
                            "ZULIP_RUST_BROWSER_REDIRECT_LANGUAGES": "fr,pt-br",
                            "ZULIP_RUST_DEACTIVATION_NOTICE_LOGIN_PATH": login_path,
                            "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(key_file),
                            "ZULIP_RUST_DJANGO_AUTH_BACKENDS": '["zproject.backends.EmailAuthBackend"]',
                            "ZULIP_RUST_SESSION_COOKIE_NAME": settings.SESSION_COOKIE_NAME,
                            "ZULIP_RUST_CSRF_COOKIE_NAME": settings.CSRF_COOKIE_NAME,
                        }
                    ) as port,
                ):
                    for prefix in ("", "/fr", "/pt-br"):
                        for method in ("GET", "HEAD"):
                            path = f"{prefix}/accounts/deactivated/?next=/help/"
                            with self.subTest(login_path=login_path, path=path, method=method):
                                django = Client().generic(
                                    method, path, secure=True, headers={**headers, "Host": host}
                                )
                                status, body, returned_headers, _ = request_test_http(
                                    port, method, host, headers, path
                                )
                                self.assertEqual(status, 302)
                                self.assertEqual(status, django.status_code)
                                self.assertEqual(body, django.content)
                                for name, value in returned_headers.items():
                                    self.assertEqual(value, django.headers.get(name), name)

                    for path, method, rejected_headers in (
                        ("/de/accounts/deactivated/", "GET", headers),
                        ("/%66r/accounts/deactivated/", "GET", headers),
                        ("/fr/accounts/deactivated/", "POST", headers),
                        ("/fr/accounts/deactivated/", "GET", {"Cookie": "django_language=fr"}),
                        ("/fr/accounts/deactivated/", "HEAD", {"Authorization": "Basic fixture"}),
                    ):
                        self.assert_falls_back(port, method, host, rejected_headers, path)

                    realm.deactivated = True
                    realm.save(update_fields=["deactivated"])
                    try:
                        path = "/fr/accounts/deactivated/"
                        django = Client().get(path, secure=True, headers={"Host": host})
                        with override("fr"):
                            self.assertContains(
                                django, gettext("This organization has been deactivated.")
                            )
                        self.assert_falls_back(port, "GET", host, headers, path)
                    finally:
                        realm.deactivated = False
                        realm.save(update_fields=["deactivated"])

    def assert_falls_back(
        self, port: int, method: str, host: str, headers: dict[str, str], path: str
    ) -> None:
        status, _, response, _ = request_test_http(
            port, method, host, headers, path, extra_response_headers=("X-Accel-Redirect",)
        )
        self.assertEqual(status, 501)
        self.assertEqual(response["X-Accel-Redirect"], "@zulip_django_browser_redirect")

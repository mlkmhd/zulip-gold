import os
import re
from contextlib import ExitStack
from datetime import timedelta
from http.cookies import SimpleCookie
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import skipUnless

import orjson
from django.conf import settings
from django.contrib.contenttypes.models import ContentType
from django.core.management import call_command
from django.test import Client
from django.utils.timezone import now

from confirmation.models import Confirmation, generate_key
from zerver.lib.test_classes import ZulipTransactionTestCase
from zerver.lib.test_rust_http import request_test_http, rust_http_service
from zerver.models import PreregistrationUser, Realm

CSRF_TOKEN = re.compile(rb'(?<= name="csrfmiddlewaretoken" value=")[A-Za-z0-9]{64}(?=")')


@skipUnless(os.environ.get("ZULIP_RUST_HTTP_BIN"), "Rust HTTP listener is unavailable")
class RustCreationPagesTest(ZulipTransactionTestCase):
    def test_creation_forms_match_django_and_check_root_availability(self) -> None:
        host = self.example_user("hamlet").realm.host
        browser = {"User-Agent": "Mozilla/5.0"}
        with (
            TemporaryDirectory() as directory,
            self.settings(
                EXTERNAL_URI_SCHEME="https://",
                CSRF_COOKIE_SECURE=True,
                OPEN_REALM_CREATION=True,
                DEMO_ORG_DEADLINE_DAYS=30,
                ROOT_DOMAIN_LANDING_PAGE=False,
            ),
        ):
            snapshot = Path(directory) / "pages.json"
            call_command(
                "export_rust_public_pages",
                str(snapshot),
                "zulip",
                language=["en", "fr", "pt-br"],
                auth_pages=True,
                organization_creation=True,
            )
            exported = orjson.loads(snapshot.read_bytes())
            self.assertFalse(exported["creation_root_realm_exists"])
            with rust_http_service({"ZULIP_RUST_PUBLIC_PAGES_SNAPSHOT": str(snapshot)}) as port:
                for prefix, language in (("", "en"), ("/fr", "fr"), ("/pt-br", "pt-br")):
                    headers = {**browser, "Accept-Language": language}
                    for form in ("/new/", "/new/demo/"):
                        path = prefix + form
                        for method in ("GET", "HEAD"):
                            with self.subTest(path=path, method=method):
                                django = Client().generic(
                                    method, path, secure=True, headers={**headers, "Host": host}
                                )
                                status, body, response_headers, _ = request_test_http(
                                    port, method, host, headers, path
                                )
                                self.assertEqual(status, 200)
                                self.assertEqual(status, django.status_code)
                                self.assertEqual(
                                    CSRF_TOKEN.sub(b"CSRF", body),
                                    CSRF_TOKEN.sub(b"CSRF", django.content),
                                )
                                for name, value in response_headers.items():
                                    if name != "Set-Cookie":
                                        self.assertEqual(value, django.headers.get(name), name)
                                self.assert_csrf_cookie(
                                    response_headers["Set-Cookie"], django.cookies
                                )
                                if method == "GET":
                                    tokens = CSRF_TOKEN.findall(body)
                                    self.assert_length(tokens, 1)
                                    client = Client(enforce_csrf_checks=True)
                                    raw_cookie = response_headers["Set-Cookie"]
                                    assert raw_cookie is not None
                                    name = settings.CSRF_COOKIE_NAME
                                    client.cookies[name] = SimpleCookie(raw_cookie)[name].value
                                    # Required fields are omitted, so Django only renders the errors.
                                    response = client.post(
                                        path,
                                        {"csrfmiddlewaretoken": tokens[0].decode()},
                                        secure=True,
                                        headers={
                                            **headers,
                                            "Host": host,
                                            "Origin": f"https://{host}",
                                        },
                                    )
                                    self.assertEqual(response.status_code, 200)

                for method, path, headers in (
                    ("GET", "/new/", browser),
                    ("GET", "/fr/new/", {**browser, "Accept-Language": "en"}),
                    ("GET", "/pt-br/new/demo/", {**browser, "Accept-Language": "pt-br;q=0.8"}),
                    ("GET", "/fr/new/?source=link", {**browser, "Accept-Language": "fr"}),
                    ("GET", "/fr/new/", {**browser, "Accept-Language": "fr", "Cookie": "x=1"}),
                    ("POST", "/new/demo/", {**browser, "Accept-Language": "en"}),
                ):
                    self.assert_falls_back(port, method, host, headers, path)

                existing = Realm.objects.get(string_id="zephyr")
                realms = Realm.objects.filter(id=existing.id)
                realms.update(string_id=Realm.SUBDOMAIN_FOR_ROOT_DOMAIN)
                try:
                    for path in ("/fr/new/", "/fr/new/demo/"):
                        self.assert_falls_back(
                            port, "GET", host, {**browser, "Accept-Language": "fr"}, path
                        )
                finally:
                    realms.update(string_id=existing.string_id)

    def test_signup_confirmation_form_validates_each_key(self) -> None:
        realm = self.example_user("hamlet").realm
        headers = {"User-Agent": "Mozilla/5.0", "Accept-Language": "en"}
        with (
            ExitStack() as cleanups,
            TemporaryDirectory() as directory,
            self.settings(EXTERNAL_URI_SCHEME="https://", CSRF_COOKIE_SECURE=True),
        ):
            snapshot = Path(directory) / "pages.json"
            call_command(
                "export_rust_public_pages",
                str(snapshot),
                realm.subdomain,
                language=["en"],
                auth_pages=True,
                signup_confirmation=True,
            )

            def issue_confirmation(email: str) -> tuple[PreregistrationUser, Confirmation]:
                preregistration = PreregistrationUser.objects.create(email=email, realm=realm)
                cleanups.callback(preregistration.delete)
                content_type = ContentType.objects.get_for_model(PreregistrationUser)
                confirmation = Confirmation.objects.create(
                    content_type=content_type,
                    object_id=preregistration.id,
                    date_sent=now(),
                    expiry_date=now() + timedelta(days=1),
                    confirmation_key=generate_key(),
                    realm=realm,
                    type=Confirmation.USER_REGISTRATION,
                )
                return preregistration, confirmation

            pairs = [
                issue_confirmation(f"signup-confirmation-{index}@example.org") for index in range(2)
            ]
            with rust_http_service({"ZULIP_RUST_PUBLIC_PAGES_SNAPSHOT": str(snapshot)}) as port:
                for preregistration, confirmation in pairs:
                    path = f"/accounts/do_confirm/{confirmation.confirmation_key}"
                    for method in ("GET", "HEAD"):
                        django = Client().generic(
                            method, path, secure=True, headers={**headers, "Host": realm.host}
                        )
                        status, body, response_headers, _ = request_test_http(
                            port, method, realm.host, headers, path
                        )
                        self.assertEqual((status, django.status_code), (200, 200))
                        self.assertEqual(
                            CSRF_TOKEN.sub(b"CSRF", body),
                            CSRF_TOKEN.sub(b"CSRF", django.content),
                        )
                        for name, value in response_headers.items():
                            if name != "Set-Cookie":
                                self.assertEqual(value, django.headers.get(name), name)
                        self.assert_csrf_cookie(response_headers["Set-Cookie"], django.cookies)
                    preregistration.refresh_from_db()
                    self.assertEqual(preregistration.status, 0)
                    self.assertIsNone(preregistration.created_user_id)

                _, expired = pairs[0]
                path = f"/accounts/do_confirm/{expired.confirmation_key}"
                self.assert_falls_back(port, "GET", realm.host, headers, path + "?next=/")
                expired.expiry_date = now() - timedelta(seconds=10)
                expired.save(update_fields=["expiry_date"])
                self.assert_falls_back(port, "GET", realm.host, headers, path)

                _, valid = pairs[1]
                Confirmation.objects.create(
                    content_type=valid.content_type,
                    object_id=valid.object_id,
                    date_sent=now(),
                    expiry_date=now() + timedelta(days=1),
                    confirmation_key=generate_key(),
                    realm=realm,
                    type=Confirmation.USER_REGISTRATION,
                )
                path = f"/accounts/do_confirm/{valid.confirmation_key}"
                self.assert_falls_back(port, "GET", realm.host, headers, path)

    def assert_csrf_cookie(self, raw_cookie: str | None, expected: SimpleCookie) -> None:
        assert raw_cookie is not None
        name = settings.CSRF_COOKIE_NAME
        cookie = SimpleCookie(raw_cookie)[name]
        for attribute in ("path", "max-age", "httponly", "secure", "samesite"):
            self.assertEqual(str(cookie[attribute]), str(expected[name][attribute]))

    def assert_falls_back(
        self, port: int, method: str, host: str, headers: dict[str, str], path: str
    ) -> None:
        status, _, response, _ = request_test_http(
            port, method, host, headers, path, extra_response_headers=("X-Accel-Redirect",)
        )
        self.assertEqual(status, 501)
        self.assertEqual(response["X-Accel-Redirect"], "@zulip_django_public_pages")

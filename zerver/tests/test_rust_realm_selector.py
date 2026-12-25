import os
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import skipUnless
from urllib.parse import urlencode

import orjson
from django.conf import settings
from django.test import Client

from zerver.lib.test_classes import ZulipTransactionTestCase
from zerver.lib.test_rust_http import request_test_http, rust_http_service
from zerver.models import Realm


@skipUnless(os.environ.get("ZULIP_RUST_HTTP_BIN"), "Rust listener required for selector parity")
class RustRealmSelectorTest(ZulipTransactionTestCase):
    def test_submit_matches_django_for_configured_organizations(self) -> None:
        host = self.example_user("hamlet").realm.host
        headers = {"Accept-Language": "de", "Origin": f"https://{host}"}
        content_type = "application/x-www-form-urlencoded"
        with (
            TemporaryDirectory() as directory,
            self.settings(
                EXTERNAL_URI_SCHEME="https://",
                CSRF_COOKIE_SECURE=True,
                REALM_HOSTS={"zephyr": "accounts.example.test"},
            ),
        ):
            config = Path(directory) / "selector.json"
            config.write_bytes(
                orjson.dumps(
                    {
                        "origin": f"https://{host}",
                        "login_path": "/login/",
                        "csrf_cookie_name": settings.CSRF_COOKIE_NAME,
                        "realm_origins": {
                            "zephyr": "https://accounts.example.test",
                            "lear": "https://lear.testserver",
                            "missing": "https://missing.testserver",
                        },
                        "languages": ["fr", "pt-br"],
                    }
                )
            )
            client = Client(enforce_csrf_checks=True)
            form = client.get("/accounts/go/", secure=True, headers={**headers, "Host": host})
            token = form.cookies[settings.CSRF_COOKIE_NAME].value
            rust_headers = {
                **headers,
                "Content-Type": content_type,
                "Cookie": f"{settings.CSRF_COOKIE_NAME}={token}",
            }
            target = Realm.objects.get(string_id="lear")
            target.deactivated = True
            target.save(update_fields=["deactivated"])
            try:
                with rust_http_service({"ZULIP_RUST_REALM_SELECTOR_CONFIG": str(config)}) as port:
                    for prefix in ("", "/fr", "/pt-br"):
                        for query, values in (
                            ("", {"subdomain": " zephyr "}),
                            ("?next=%2Faccounts%2Fpassword%2Freset%2F", {"subdomain": "lear"}),
                            ("?next=query", {"subdomain": "zephyr", "next": "/help/?x=é&v=~*+"}),
                            ("?next=query", {"subdomain": "zephyr", "next": ""}),
                        ):
                            path = f"{prefix}/accounts/go/{query}"
                            body = urlencode({"csrfmiddlewaretoken": token, **values})
                            with self.subTest(path=path, values=values):
                                django = client.post(
                                    path,
                                    body,
                                    content_type=content_type,
                                    secure=True,
                                    headers={**headers, "Host": host},
                                )
                                status, returned_body, returned_headers, _ = request_test_http(
                                    port,
                                    "POST",
                                    host,
                                    rust_headers,
                                    f"/_zulip_rust/realm-selector{path}",
                                    body=body,
                                )
                                self.assertEqual(status, 302)
                                self.assertEqual(status, django.status_code)
                                self.assertEqual(returned_body, django.content)
                                self.assertFalse(django.cookies)
                                for name, value in returned_headers.items():
                                    self.assertEqual(value, django.headers.get(name), name)

                    for path, subdomain, csrf, request_headers in (
                        ("/accounts/go/", "missing", token, rust_headers),
                        ("/accounts/go/", "zulip", token, rust_headers),
                        ("/accounts/go/", "zephyr", "invalid", rust_headers),
                        (
                            "/accounts/go/",
                            "zephyr",
                            token,
                            {**rust_headers, "Origin": "https://other.testserver"},
                        ),
                        ("/de/accounts/go/", "zephyr", token, rust_headers),
                        (
                            "/accounts/go/",
                            "zephyr",
                            token,
                            {
                                **rust_headers,
                                "Cookie": f"{rust_headers['Cookie']}; django_language=fr",
                            },
                        ),
                    ):
                        status, _, response, _ = request_test_http(
                            port,
                            "POST",
                            host,
                            request_headers,
                            f"/_zulip_rust/realm-selector{path}",
                            body=urlencode({"csrfmiddlewaretoken": csrf, "subdomain": subdomain}),
                            extra_response_headers=("X-Accel-Redirect",),
                        )
                        self.assertEqual(status, 501)
                        self.assertEqual(
                            response["X-Accel-Redirect"], "@zulip_django_realm_selector"
                        )
                    status, _, response, _ = request_test_http(
                        port,
                        "POST",
                        host,
                        rust_headers,
                        "/_zulip_rust/realm-selector/accounts/go/",
                        body=urlencode({"csrfmiddlewaretoken": token, "subdomain": "zephyr"})
                        + "&" * 1000,
                        extra_response_headers=("X-Accel-Redirect",),
                    )
                    self.assertEqual(status, 501)
                    self.assertEqual(response["X-Accel-Redirect"], "@zulip_django_realm_selector")
            finally:
                target.deactivated = False
                target.save(update_fields=["deactivated"])

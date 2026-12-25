import os
import re
from http.cookies import SimpleCookie
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import mock, skipUnless

import orjson
from django.conf import settings
from django.core.management import call_command
from django.test import Client
from django.utils.http import parse_http_date_safe

from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.test_rust_http import request_test_http, rust_http_service
from zerver.lib.url_redirects import (
    API_DOCUMENTATION_REDIRECTS,
    LANDING_PAGE_REDIRECTS,
    POLICY_DOCUMENTATION_REDIRECTS,
    get_integration_category_redirects,
)
from zerver.models import Stream


class PublicURLTest(ZulipTestCase):
    """
    Account creation URLs are accessible even when not logged in. Authenticated
    URLs redirect to a page.
    """

    def fetch(self, method: str, urls: list[str], expected_status: int) -> None:
        for url in urls:
            # e.g. self.client_post(url) if method is "post"
            response = getattr(self, method)(url)
            self.assertEqual(
                response.status_code,
                expected_status,
                msg=f"Expected {expected_status}, received {response.status_code} for {method} to {url}",
            )

    def test_api_doc_pages(self) -> None:
        # Test all files in api_docs documentation directory (except for 'index.md',
        # 'missing.md', "api-doc-template.md", `api_docs/include/` and `api_docs/unmerged.d/` files).

        api_doc_urls = []
        for doc in os.listdir("./api_docs/"):
            if doc.startswith(".") or "~" in doc or "#" in doc:
                continue  # nocoverage -- just here for convenience
            if doc in {"index.md", "include", "missing.md", "api-doc-template.md", "unmerged.d"}:
                continue
            url = "/api/" + os.path.splitext(doc)[0]  # Strip the extension.
            api_doc_urls.append(url)

        expected_tag = """<meta property="og:description" content="This is an API docs page" />"""

        for url in api_doc_urls:
            with mock.patch(
                "zerver.lib.html_to_text.html_to_text", return_value="This is an API docs page"
            ) as m:
                response = self.client_get(url)
                m.assert_called_once()
                self.assertIn(expected_tag, response.content.decode())
                self.assertEqual(response.status_code, 200)

    @skipUnless(os.environ.get("ZULIP_RUST_HTTP_BIN"), "Rust HTTP listener is unavailable")
    def test_rust_localized_integration_pages(self) -> None:
        paths = (
            "/fr/integrations/",
            "/fr/integrations/category/communication",
            "/fr/integrations/github",
        )
        host = self.example_user("hamlet").realm.host
        headers = {"User-Agent": "Mozilla/5.0", "Accept-Language": "en, de;q=0.5"}
        accept_languages = dict.fromkeys(paths, headers["Accept-Language"])
        accept_languages["/integrations/"] = "fr"
        with TemporaryDirectory() as directory, self.settings(EXTERNAL_URI_SCHEME="https://"):
            snapshot = Path(directory) / "pages.json"
            call_command(
                "export_rust_public_pages",
                str(snapshot),
                "zulip",
                language=["fr"],
                article=["/integrations/github"],
                localized_integrations=True,
            )
            with rust_http_service({"ZULIP_RUST_PUBLIC_PAGES_SNAPSHOT": str(snapshot)}) as port:
                for path, accept_language in accept_languages.items():
                    request_headers = {**headers, "Accept-Language": accept_language}
                    for method in ("GET", "HEAD"):
                        with self.subTest(path=path, method=method):
                            django = Client().generic(
                                method, path, secure=True, headers={**request_headers, "Host": host}
                            )
                            self.assertEqual(django.status_code, 200)
                            self.assertEqual(django.headers["Content-Language"], "fr")
                            status, body, rust_headers, _ = request_test_http(
                                port,
                                method,
                                host,
                                request_headers,
                                path,
                                extra_response_headers=(
                                    "Content-Security-Policy",
                                    "Referrer-Policy",
                                    "X-Accel-Redirect",
                                    "X-Content-Type-Options",
                                    "X-Frame-Options",
                                ),
                            )
                            self.assertEqual(status, 200)
                            self.assertEqual(body, django.content)
                            for name, value in rust_headers.items():
                                self.assertEqual(value, django.headers.get(name), name)

                for path, request_headers in (
                    ("/de/integrations/", headers),
                    ("/fr/integrations/?category=communication", headers),
                    ("/fr/integrations/gitlab", headers),
                    (paths[0], {**headers, "Cookie": "sessionid=fixture"}),
                ):
                    with self.subTest(path=path, fallback=True):
                        status, _, rust_headers, _ = request_test_http(
                            port,
                            "GET",
                            host,
                            request_headers,
                            path,
                            extra_response_headers=("X-Accel-Redirect",),
                        )
                        self.assertEqual(status, 501)
                        self.assertEqual(
                            rust_headers["X-Accel-Redirect"], "@zulip_django_public_pages"
                        )

    @skipUnless(os.environ.get("ZULIP_RUST_HTTP_BIN"), "Rust HTTP listener is unavailable")
    def test_rust_localized_account_recovery_pages(self) -> None:
        forms = ("/fr/accounts/password/reset/", "/fr/accounts/find/", "/fr/accounts/go/")
        status_pages = ("/fr/accounts/password/reset/done/", "/fr/accounts/password/done/")
        selector = "/fr/accounts/go/"
        host = self.example_user("hamlet").realm.host
        headers = {"User-Agent": "Mozilla/5.0", "Accept-Language": "en, de;q=0.5"}
        csrf_field = re.compile(rb'(?<= name="csrfmiddlewaretoken" value=")[A-Za-z0-9]{64}(?=")')
        with (
            TemporaryDirectory() as directory,
            self.settings(EXTERNAL_URI_SCHEME="https://", CSRF_COOKIE_SECURE=True),
        ):
            snapshot = Path(directory) / "pages.json"
            call_command(
                "export_rust_public_pages",
                str(snapshot),
                "zulip",
                language=["fr"],
                auth_pages=True,
                localized_recovery=True,
            )
            environment = {"ZULIP_RUST_PUBLIC_PAGES_SNAPSHOT": str(snapshot)}
            with rust_http_service(environment) as port:
                for path in (*forms, *status_pages):
                    for method in ("GET", "HEAD"):
                        with self.subTest(path=path, method=method):
                            django = Client().generic(
                                method, path, secure=True, headers={**headers, "Host": host}
                            )
                            self.assertEqual(django.status_code, 200)
                            self.assertEqual(django.headers["Content-Language"], "fr")
                            status, body, rust_headers, _ = request_test_http(
                                port,
                                method,
                                host,
                                headers,
                                path,
                                extra_response_headers=(
                                    "Content-Security-Policy",
                                    "Referrer-Policy",
                                    "X-Content-Type-Options",
                                    "X-Frame-Options",
                                ),
                            )
                            self.assertEqual(status, 200)
                            for name, value in rust_headers.items():
                                if name != "Set-Cookie":
                                    self.assertEqual(value, django.headers.get(name), name)

                            raw_cookie = rust_headers["Set-Cookie"]
                            if path in forms:
                                assert raw_cookie is not None
                                name = settings.CSRF_COOKIE_NAME
                                cookie = SimpleCookie(raw_cookie)[name]
                                for attribute in (
                                    "path",
                                    "max-age",
                                    "httponly",
                                    "secure",
                                    "samesite",
                                ):
                                    self.assertEqual(
                                        str(cookie[attribute]), str(django.cookies[name][attribute])
                                    )
                                if method == "GET":
                                    tokens = csrf_field.findall(body)
                                    self.assert_length(tokens, 1)
                                    # Submit to the read-only Django selector with CSRF checks enabled.
                                    client = Client(enforce_csrf_checks=True)
                                    client.cookies[name] = cookie.value
                                    post_headers = {"Host": host, "Origin": f"https://{host}"}
                                    with self.assertLogs("django.security.csrf", level="WARNING"):
                                        rejected = client.post(
                                            selector, secure=True, headers=post_headers
                                        )
                                    self.assertEqual(rejected.status_code, 403)
                                    client.cookies[name] = cookie.value
                                    submission = client.post(
                                        selector,
                                        {"csrfmiddlewaretoken": tokens[0].decode()},
                                        secure=True,
                                        headers=post_headers,
                                    )
                                    self.assertEqual(submission.status_code, 200)
                            else:
                                self.assertIsNone(raw_cookie)
                            self.assertEqual(
                                csrf_field.sub(b"CSRF", body),
                                csrf_field.sub(b"CSRF", django.content),
                            )

                for method, path, request_headers in (
                    ("POST", selector, headers),
                    ("GET", "/de/accounts/password/done/", headers),
                    ("GET", f"{selector}?next=/", headers),
                    ("GET", selector, {**headers, "Cookie": "sessionid=fixture"}),
                    ("GET", status_pages[0], {**headers, "Authorization": "Bearer fixture"}),
                ):
                    with self.subTest(path=path, method=method, fallback=True):
                        status, _, rust_headers, _ = request_test_http(
                            port,
                            method,
                            host,
                            request_headers,
                            path,
                            extra_response_headers=("X-Accel-Redirect",),
                        )
                        self.assertEqual(status, 501)
                        self.assertEqual(
                            rust_headers["X-Accel-Redirect"], "@zulip_django_public_pages"
                        )

            document = orjson.loads(snapshot.read_bytes())
            document["auth"]["realm_revision"] = "0"
            snapshot.write_bytes(orjson.dumps(document))
            with rust_http_service(environment) as port:
                for path in (*forms, *status_pages):
                    with self.subTest(path=path, stale=True):
                        status, _, rust_headers, _ = request_test_http(
                            port,
                            "GET",
                            host,
                            headers,
                            path,
                            extra_response_headers=("X-Accel-Redirect",),
                        )
                        self.assertEqual(status, 501)
                        self.assertEqual(
                            rust_headers["X-Accel-Redirect"], "@zulip_django_public_pages"
                        )

    @skipUnless(os.environ.get("ZULIP_RUST_HTTP_BIN"), "Rust HTTP listener is unavailable")
    def test_rust_localized_login_and_signup_pages(self) -> None:
        login = ("/fr/login/", "/fr/accounts/login/")
        signup = ("/fr/register/", "/fr/accounts/home/")
        host = self.example_user("hamlet").realm.host
        headers = {"User-Agent": "Mozilla/5.0", "Accept-Language": "en, de;q=0.5"}
        csrf_field = re.compile(rb'(?<= name="csrfmiddlewaretoken" value=")[A-Za-z0-9]{64}(?=")')
        with (
            TemporaryDirectory() as directory,
            self.settings(EXTERNAL_URI_SCHEME="https://", CSRF_COOKIE_SECURE=True),
        ):
            snapshot = Path(directory) / "pages.json"
            call_command(
                "export_rust_public_pages",
                str(snapshot),
                "zulip",
                language=["fr"],
                auth_pages=True,
                localized_login_and_signup=True,
            )
            secret = Path(directory) / "session-signing-key"
            secret.write_text("localized-entry-test-key", encoding="utf-8")
            secret.chmod(0o600)
            snapshot_env = {"ZULIP_RUST_PUBLIC_PAGES_SNAPSHOT": str(snapshot)}
            browser_env = {
                **snapshot_env,
                "ZULIP_RUST_BROWSER_REDIRECT_ORIGIN_WITHOUT_2FA": f"https://{host}",
                "ZULIP_RUST_BROWSER_REDIRECT_REALM": "zulip",
                "ZULIP_RUST_BROWSER_REDIRECT_LANGUAGES": "fr,pt-br",
                "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(secret),
                "ZULIP_RUST_DJANGO_AUTH_BACKENDS": '["zproject.backends.EmailAuthBackend"]',
                "ZULIP_RUST_SESSION_COOKIE_NAME": settings.SESSION_COOKIE_NAME,
                "ZULIP_RUST_CSRF_COOKIE_NAME": settings.CSRF_COOKIE_NAME,
            }
            with rust_http_service(browser_env) as port:
                for path in (*login, *signup):
                    for method in ("GET", "HEAD"):
                        with self.subTest(path=path, method=method):
                            django = Client().generic(
                                method, path, secure=True, headers={**headers, "Host": host}
                            )
                            self.assertEqual(django.status_code, 200)
                            self.assertEqual(django.headers["Content-Language"], "fr")
                            status, body, rust_headers, expires = request_test_http(
                                port, method, host, headers, path
                            )
                            self.assertEqual(status, 200)
                            for name in (
                                "Content-Type",
                                "Content-Length",
                                "Content-Language",
                                "Vary",
                                "Cache-Control",
                            ):
                                self.assertEqual(rust_headers[name], django.headers.get(name), name)
                            if path in login:
                                assert expires is not None
                                rust_expires = parse_http_date_safe(expires)
                                django_expires = parse_http_date_safe(django.headers["Expires"])
                                assert rust_expires is not None and django_expires is not None
                                self.assertLessEqual(abs(rust_expires - django_expires), 5)
                            else:
                                self.assertIsNone(expires)
                            self.assertEqual(
                                csrf_field.sub(b"CSRF", body),
                                csrf_field.sub(b"CSRF", django.content),
                            )
                            raw_cookie = rust_headers["Set-Cookie"]
                            assert raw_cookie is not None
                            cookie_name = settings.CSRF_COOKIE_NAME
                            client = Client(enforce_csrf_checks=True)
                            client.cookies[cookie_name] = SimpleCookie(raw_cookie)[
                                cookie_name
                            ].value
                            if method == "GET":
                                tokens = csrf_field.findall(body)
                                self.assert_length(tokens, 2 if path in login else 1)
                                for token in tokens:
                                    result = client.post(
                                        "/fr/accounts/go/",
                                        {"csrfmiddlewaretoken": token.decode()},
                                        secure=True,
                                        headers={"Host": host, "Origin": f"https://{host}"},
                                    )
                                    self.assertEqual(result.status_code, 200)

                for path, request_headers, fallback in (
                    ("/pt-br/login/", headers, "@zulip_django_browser_redirect"),
                    (f"{login[0]}?preview=1", headers, "@zulip_django_browser_redirect"),
                    (
                        login[1],
                        {**headers, "Cookie": "theme=fixture"},
                        "@zulip_django_browser_redirect",
                    ),
                    (
                        signup[0],
                        {**headers, "Cookie": "theme=fixture"},
                        "@zulip_django_public_pages",
                    ),
                ):
                    with self.subTest(path=path, fallback=True):
                        status, _, rust_headers, _ = request_test_http(
                            port,
                            "GET",
                            host,
                            request_headers,
                            path,
                            extra_response_headers=("X-Accel-Redirect",),
                        )
                        self.assertEqual(status, 501)
                        self.assertEqual(rust_headers["X-Accel-Redirect"], fallback)

            with rust_http_service(snapshot_env) as port:
                for path in (*login, "/accounts/login/"):
                    with self.subTest(path=path, browser_redirects=False):
                        request_headers = (
                            {**headers, "Accept-Language": "fr"}
                            if path == "/accounts/login/"
                            else headers
                        )
                        status, _, rust_headers, expires = request_test_http(
                            port, "HEAD", host, request_headers, path
                        )
                        self.assertEqual(status, 200)
                        self.assertEqual(rust_headers["Content-Language"], "fr")
                        self.assertIsNotNone(rust_headers["Set-Cookie"])
                        self.assertIsNotNone(expires)

    def test_design_testing_pages(self) -> None:
        urls = {
            "/devtools/buttons/": "Button styles browser",
            "/devtools/banners/": "Banner styles browser",
            "/devtools/inputs/": "Input styles browser",
        }

        for url, expected_content in urls.items():
            result = self.client_get(url)
            self.assertEqual(result.status_code, 200)
            self.assert_in_success_response([expected_content], result)

    def test_public_urls(self) -> None:
        """
        Test which views are accessible when not logged in.
        """
        # FIXME: We should also test the Tornado URLs -- this codepath
        # can't do so because this Django test mechanism doesn't go
        # through Tornado.
        denmark_stream_id = Stream.objects.get(name="Denmark").id
        get_urls = {
            200: [
                "/accounts/home/",
                "/accounts/login/",
                "/en/accounts/home/",
                "/ru/accounts/home/",
                "/en/accounts/login/",
                "/ru/accounts/login/",
                "/api/",
                # Since web-public streams are enabled in this `zulip`
                # instance, the public access experience is loaded directly.
                "/",
                "/en/",
                "/ru/",
            ],
            400: [
                "/json/messages",
            ],
            401: [
                f"/json/streams/{denmark_stream_id}/members",
                "/api/v1/users/me/subscriptions",
                "/api/v1/messages",
                "/api/v1/streams",
            ],
            404: [
                "/api/api-doc-template",
                "/api/nonexistent",
                "/api/include/admin",
                "/api/" + "z" * 1000,
            ],
        }

        post_urls = {
            200: ["/accounts/login/"],
            302: ["/accounts/logout/"],
            401: [
                "/json/messages",
                "/json/invites",
                "/api/v1/users/me/subscriptions/properties",
                "/json/fetch_api_key",
                "/json/users/me/subscriptions",
                "/api/v1/users/me/subscriptions",
                "/json/export/realm",
            ],
            400: [
                "/api/v1/external/github",
                "/api/v1/fetch_api_key",
            ],
        }
        patch_urls = {
            401: ["/json/settings"],
        }

        for status_code, url_set in get_urls.items():
            self.fetch("client_get", url_set, status_code)
        for status_code, url_set in post_urls.items():
            self.fetch("client_post", url_set, status_code)
        for status_code, url_set in patch_urls.items():
            self.fetch("client_patch", url_set, status_code)

    def test_config_error_endpoints_dev_env(self) -> None:
        """
        The content of these pages is tested separately.
        Here we simply sanity-check that all the URLs load
        correctly.
        """
        auth_error_pages = [
            "apple",
            "dev_not_supported",
            "github",
            "gitlab",
            "google",
            "ldap",
            "remote_user_backend_disabled",
            "remote_user_header_missing",
            "saml",
            "smtp",
        ]
        urls = [f"/config-error/{err_page_name}" for err_page_name in auth_error_pages]
        with self.settings(DEVELOPMENT=True):
            for url in urls:
                with self.assertLogs("django.request", level="ERROR") as m:
                    response = self.client_get(url)
                    self.assertEqual(response.status_code, 500)
                    self.assert_in_response("Configuration error", response)
                    self.assertEqual(
                        m.output,
                        [f"ERROR:django.request:Internal Server Error: {url}"],
                    )


class ErrorPageTest(ZulipTestCase):
    def test_bogus_http_host(self) -> None:
        # This tests that we've successfully worked around a certain bug in
        # Django's exception handling.  The enforce_csrf_checks=True,
        # secure=True, and HTTP_REFERER with an `https:` scheme are all
        # there to get us down just the right path for Django to blow up
        # when presented with an HTTP_HOST that's not a valid DNS name.
        client = Client(enforce_csrf_checks=True)
        result = client.post(
            "/json/users", secure=True, HTTP_REFERER="https://somewhere", HTTP_HOST="$nonsense"
        )
        self.assertEqual(result.status_code, 400)


class RedirectURLTest(ZulipTestCase):
    @skipUnless(os.environ.get("ZULIP_RUST_HTTP_BIN"), "Rust HTTP listener is unavailable")
    def test_rust_localized_social_auth_starts(self) -> None:
        host = self.example_user("hamlet").realm.host
        headers = {"Accept-Language": "de", "User-Agent": "Mozilla/5.0"}
        query = "?next=ignored&next=%2Fa+b%2A~&multiuse_object_key=%2B"
        paths = (
            "/accounts/login/social/github",
            "/accounts/register/social/github",
            "/accounts/login/google/",
            "/accounts/register/social/oidc/fixture-idp",
            "/accounts/login/social/saml/test_idp",
        )
        with (
            TemporaryDirectory() as directory,
            self.settings(
                EXTERNAL_URI_SCHEME="https://",
                SOCIAL_AUTH_SUBDOMAIN="auth",
                SOCIAL_AUTH_GITHUB_KEY="fixture",
                SOCIAL_AUTH_GITHUB_SECRET="fixture",
                SOCIAL_AUTH_GOOGLE_KEY="fixture",
                SOCIAL_AUTH_GOOGLE_SECRET="fixture",
                SOCIAL_AUTH_OIDC_ENABLED_IDPS={
                    "fixture-idp": {
                        "oidc_url": "https://idp.example.test",
                        "client_id": "fixture",
                        "secret": "fixture",
                    }
                },
            ),
        ):
            policy_path = Path(directory) / "settings.json"
            call_command("export_rust_public_settings", str(policy_path), social_auth_start=True)
            environment = {
                "ZULIP_RUST_PUBLIC_SETTINGS_POLICY": str(policy_path),
                "ZULIP_RUST_SOCIAL_AUTH_START_REALM": "zulip",
                "ZULIP_RUST_SOCIAL_AUTH_START_LANGUAGES": "fr,pt-br",
            }
            with rust_http_service(environment) as port:
                for prefix in ("", "/fr", "/pt-br"):
                    for path in paths:
                        target = f"{prefix}{path}{query}"
                        for method in ("GET", "HEAD"):
                            with self.subTest(path=target, method=method):
                                django = Client().generic(
                                    method, target, secure=True, headers={**headers, "Host": host}
                                )
                                self.assertEqual(django.status_code, 302)
                                self.assertEqual(
                                    django.headers["Content-Language"], prefix[1:] or "de"
                                )
                                status, body, rust_headers, _ = request_test_http(
                                    port, method, host, headers, target
                                )
                                self.assertEqual(status, 302)
                                self.assertEqual(body, django.content)
                                for name in (
                                    "Location",
                                    "Content-Type",
                                    "Content-Length",
                                    "Content-Language",
                                    "Vary",
                                ):
                                    self.assertEqual(
                                        rust_headers[name], django.headers.get(name), name
                                    )

                github = f"/fr{paths[0]}"
                for target, request_headers in (
                    (f"/de{paths[0]}", headers),
                    ("/fr/accounts/login/social/oidc/unconfigured", headers),
                    (f"{github}?mobile_flow_otp=fixture", headers),
                    (f"{github}?desktop_flow_otp=fixture", headers),
                    (github, {**headers, "User-Agent": "ZulipElectron/5.0.0"}),
                    (github, {**headers, "Cookie": "sessionid=fixture"}),
                ):
                    with self.subTest(path=target, fallback=True):
                        status, _, rust_headers, _ = request_test_http(
                            port,
                            "GET",
                            host,
                            request_headers,
                            target,
                            extra_response_headers=("X-Accel-Redirect",),
                        )
                        self.assertEqual(status, 501)
                        self.assertEqual(
                            rust_headers["X-Accel-Redirect"], "@zulip_django_social_auth_start"
                        )

    @skipUnless(os.environ.get("ZULIP_RUST_HTTP_BIN"), "Rust HTTP listener is unavailable")
    def test_rust_localized_root_password_reset(self) -> None:
        root_hosts = ("testserver", "www.testserver")
        destination = "/accounts/go/?next=%2Faccounts%2Fpassword%2Freset%2F"
        headers = {"Accept-Language": "de"}
        with (
            self.settings(ROOT_DOMAIN_LANDING_PAGE=True, EXTERNAL_URI_SCHEME="https://"),
            rust_http_service(
                {
                    "ZULIP_RUST_ROOT_PASSWORD_RESET_ORIGINS": ",".join(
                        f"https://{host}" for host in root_hosts
                    ),
                    "ZULIP_RUST_ROOT_PASSWORD_RESET_LANGUAGES": "fr,pt-br",
                }
            ) as port,
        ):
            for host in root_hosts:
                for language in ("fr", "pt-br"):
                    path = f"/{language}/accounts/password/reset/?next=%2Fignored&next=%2Fagain"
                    for method in ("GET", "HEAD"):
                        with self.subTest(host=host, language=language, method=method):
                            django = Client().generic(
                                method, path, secure=True, headers={**headers, "Host": host}
                            )
                            self.assertEqual(django.status_code, 302)
                            self.assertEqual(django.headers["Location"], destination)
                            self.assertEqual(django.headers["Content-Language"], language)
                            self.assertEqual(django.headers["Vary"], "Cookie")
                            status, body, rust_headers, _ = request_test_http(
                                port,
                                method,
                                host,
                                headers,
                                f"/_zulip_rust/root-password-reset{path}",
                            )
                            self.assertEqual(status, 302)
                            self.assertEqual(body, django.content)
                            for name in (
                                "Location",
                                "Content-Type",
                                "Content-Length",
                                "Content-Language",
                                "Vary",
                            ):
                                self.assertEqual(rust_headers[name], django.headers.get(name), name)

            tenant_host = self.example_user("hamlet").realm.host
            path = "/fr/accounts/password/reset/"
            django = Client().get(path, secure=True, headers={**headers, "Host": tenant_host})
            self.assertEqual(django.status_code, 200)
            status, _, rust_headers, _ = request_test_http(
                port,
                "GET",
                tenant_host,
                headers,
                f"/_zulip_rust/root-password-reset{path}",
                extra_response_headers=("X-Accel-Redirect",),
            )
            self.assertEqual(status, 501)
            self.assertEqual(rust_headers["X-Accel-Redirect"], "@zulip_django_root_password_reset")

    @skipUnless(os.environ.get("ZULIP_RUST_HTTP_BIN"), "Rust HTTP listener is unavailable")
    def test_rust_localized_integration_redirects(self) -> None:
        host = self.example_user("hamlet").realm.host
        internal = "/_zulip_rust/documentation-redirect"
        headers = {"Accept-Language": "de"}
        redirects = [
            (entry.old_url, entry.new_url) for entry in get_integration_category_redirects()
        ]
        redirects.extend(
            [
                ("/integrations/doc/github", "/integrations/github"),
                ("/integrations/doc/github/", "/integrations/github"),
            ]
        )
        query = "?x=a%20b&x=%2F&x=3"
        with rust_http_service({}) as port:
            for prefix in ("", "/en", "/fr", "/pt-br"):
                for source, target in redirects:
                    path = f"{prefix}{source}{query}"
                    for method in ("GET", "HEAD"):
                        with self.subTest(path=path, method=method):
                            django = Client().generic(
                                method, path, secure=True, headers={**headers, "Host": host}
                            )
                            self.assertEqual(django.status_code, 301)
                            self.assertEqual(django.headers["Location"], f"{target}{query}")
                            self.assertEqual(django.headers["Content-Language"], prefix[1:] or "de")
                            status, body, rust_headers, _ = request_test_http(
                                port,
                                method,
                                host,
                                headers,
                                f"{internal}{path}",
                            )
                            self.assertEqual(status, 301)
                            self.assertEqual(body, django.content)
                            for name in (
                                "Location",
                                "Content-Type",
                                "Content-Length",
                                "Content-Language",
                                "Vary",
                            ):
                                self.assertEqual(rust_headers[name], django.headers.get(name), name)

            for method, path, extra_headers in (
                ("POST", "/fr/integrations/doc/github", {}),
                ("GET", "/zz/integrations/doc/github", {}),
                ("GET", "/fr/integrations/github", {}),
                ("GET", "/fr/integrations/doc/%67ithub", {}),
                ("GET", "/fr/integrations/doc/github?x={y}", {}),
                ("GET", "/fr/integrations/doc/github", {"Cookie": "sessionid=fixture"}),
                ("GET", "/fr/integrations/doc/github", {"Authorization": "Bearer fixture"}),
            ):
                with self.subTest(path=path, method=method, fallback=True):
                    status, _, rust_headers, _ = request_test_http(
                        port,
                        method,
                        host,
                        {**headers, **extra_headers},
                        f"{internal}{path}",
                        extra_response_headers=("X-Accel-Redirect",),
                    )
                    self.assertEqual(status, 501)
                    self.assertEqual(
                        rust_headers["X-Accel-Redirect"], "@zulip_django_documentation_redirect"
                    )

    def test_api_redirects(self) -> None:
        for redirect in API_DOCUMENTATION_REDIRECTS:
            if redirect.old_url not in [
                "/api/incoming-webhooks-overview",
                "/api/incoming-webhooks-walkthrough",
            ]:
                result = self.client_get(redirect.old_url, follow=True)
                self.assert_in_success_response(["API documentation home"], result)

            result = self.client_get(redirect.old_url)
            self.assertEqual(result.status_code, 301)
            self.assertIn(redirect.new_url, result["Location"])

    def test_policy_redirects(self) -> None:
        for redirect in POLICY_DOCUMENTATION_REDIRECTS:
            result = self.client_get(redirect.old_url, follow=True)
            self.assert_in_success_response(["Policies", "Archive"], result)

    def test_landing_page_redirects(self) -> None:
        for redirect in LANDING_PAGE_REDIRECTS:
            if redirect.old_url != "/try-zulip/":
                result = self.client_get(redirect.old_url, follow=True)
                self.assert_in_success_response(["Download"], result)

            result = self.client_get(redirect.old_url)
            self.assertEqual(result.status_code, 301)
            self.assertIn(redirect.new_url, result["Location"])

            head = self.client_head(f"{redirect.old_url}?source=legacy")
            self.assertEqual(head.status_code, 301)
            self.assertEqual(head["Location"], redirect.new_url)
            self.assertEqual(head.content, b"")

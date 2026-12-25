# ruff: noqa: INP001
"""Compare deployment-specific redirects against Django over HTTP and nginx TLS."""

import argparse
import os
import shutil
import socket
import ssl
import subprocess
import threading
import time
from collections.abc import Callable, Iterator
from contextlib import closing, contextmanager
from dataclasses import dataclass, replace
from http.client import HTTPConnection, HTTPSConnection
from itertools import product
from pathlib import Path
from statistics import median
from tempfile import TemporaryDirectory
from types import ModuleType
from wsgiref.simple_server import WSGIRequestHandler, make_server

import django
from django.conf import settings
from django.conf.urls.i18n import i18n_patterns
from django.core.wsgi import get_wsgi_application
from django.http import HttpRequest, HttpResponse, HttpResponseRedirect
from django.urls import URLPattern, URLResolver, path, reverse
from django.views.generic import RedirectView
from typing_extensions import override

from zerver.lib.url_redirects import (
    LANDING_PAGE_REDIRECTS,
    SELF_HOSTED_LANDING_PAGE_REDIRECTS,
    URLRedirect,
)

ROOT = Path(__file__).resolve().parents[2]
HOST = "zulip.testserver"
INTERNAL = "/_zulip_rust/deployment-redirect"
RESPONSE_HEADERS = ("Location", "Content-Type", "Content-Language", "Vary")
LOCALIZED_LANGUAGES = ("fr", "pt-br")
SSO_START = "/accounts/login/start/sso/"
SSO_CALLBACK = "/accounts/login/sso/"
SSO_INTERNAL = "/_zulip_rust/localized-remote-sso-start"
RESET = "/accounts/password/reset/"
RESET_INTERNAL = "/_zulip_rust/root-password-reset"
ROOT_HOSTS = ("testserver", "www.testserver")


class QuietRequestHandler(WSGIRequestHandler):
    @override
    def log_message(self, format: str, *args: object) -> None:
        pass


def mark_django(
    get_response: Callable[[HttpRequest], HttpResponse],
) -> Callable[[HttpRequest], HttpResponse]:
    def respond(request: HttpRequest) -> HttpResponse:
        request.session.get("user")
        response = get_response(request)
        response["X-Redirect-Replay-Django"] = "1"
        return response

    return respond


def finish_sso(request: HttpRequest) -> HttpResponse:
    return HttpResponse("REMOTE_USER authentication")


def start_sso(request: HttpRequest) -> HttpResponse:
    if request.headers.get("User-Agent") == "ZulipElectron/5.0.0":
        return HttpResponse("Desktop sign-in")
    return HttpResponseRedirect(reverse(finish_sso, query=request.GET))


def reset_password(request: HttpRequest) -> HttpResponse:
    if request.get_host() in ROOT_HOSTS:
        return HttpResponseRedirect(
            reverse("realm_redirect", query={"next": reverse("password_reset")})
        )
    return HttpResponse("Password reset form")


def make_urlconf(mode: str, redirects: list[URLRedirect]) -> ModuleType:
    urlconf = ModuleType("deployment_redirect_reference")
    patterns: list[URLPattern | URLResolver] = [
        path(entry.old_url.lstrip("/"), RedirectView.as_view(url=entry.new_url, permanent=True))
        for entry in redirects
    ]
    if mode == "corporate":
        patterns.append(path("apps/", lambda request: HttpResponse("Corporate apps")))
        patterns = i18n_patterns(*patterns) + patterns
    elif mode == "remote-user":
        sso = [path(SSO_START[1:], start_sso), path(SSO_CALLBACK[1:], finish_sso)]
        patterns = i18n_patterns(*sso) + sso
    elif mode == "root-password-reset":
        reset = [
            path(RESET[1:], reset_password, name="password_reset"),
            path(
                "accounts/go/",
                lambda request: HttpResponse("Choose an organization"),
                name="realm_redirect",
            ),
            path(
                "accounts/password/reset/<uid>/<token>/",
                lambda request, uid, token: HttpResponse("Password reset confirmation"),
            ),
            path(
                "accounts/password/reset/done/", lambda request: HttpResponse("Password reset sent")
            ),
        ]
        patterns = i18n_patterns(*reset) + reset
    vars(urlconf)["urlpatterns"] = patterns
    return urlconf


@contextmanager
def django_server(mode: str, redirects: list[URLRedirect]) -> Iterator[int]:
    settings.ROOT_URLCONF = make_urlconf(mode, redirects)
    with make_server(
        "127.0.0.1", 0, get_wsgi_application(), handler_class=QuietRequestHandler
    ) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server.server_port
        finally:
            server.shutdown()
            thread.join()


@dataclass(frozen=True)
class Result:
    status: int
    body: bytes
    headers: tuple[str | None, ...]
    django: bool
    fallback: str | None


def request(
    port: int,
    route: str,
    *,
    method: str = "GET",
    language: str = "en",
    extra: dict[str, str] | None = None,
    tls: ssl.SSLContext | None = None,
) -> Result:
    if tls is None:
        connection: HTTPConnection = HTTPConnection("127.0.0.1", port, timeout=5)
    else:
        connection = HTTPSConnection("127.0.0.1", port, context=tls, timeout=5)
    with closing(connection):
        connection.request(
            method, route, headers={"Host": HOST, "Accept-Language": language, **(extra or {})}
        )
        response = connection.getresponse()
        return Result(
            response.status,
            response.read(),
            tuple(response.getheader(name) for name in RESPONSE_HEADERS),
            response.getheader("X-Redirect-Replay-Django") == "1",
            response.getheader("X-Accel-Redirect"),
        )


def unused_port() -> int:
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


@contextmanager
def service(command: list[str], port: int, log_path: Path, env: dict[str, str]) -> Iterator[None]:
    with (
        log_path.open("w+", encoding="utf-8") as log,
        subprocess.Popen(command, stdout=log, stderr=log, env=env) as process,
    ):
        try:
            deadline = time.monotonic() + 10
            while process.poll() is None and time.monotonic() < deadline:
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=0.1):
                        break
                except ConnectionRefusedError:
                    time.sleep(0.05)
            else:
                log.seek(0)
                raise RuntimeError(f"{command[0]} did not start:\n{log.read()}")
            yield
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


def nginx_config(
    root: Path,
    tls_port: int,
    django_port: int,
    rust_port: int,
    *,
    pilot: bool,
    localized: bool = False,
    base: str = "deployment-redirects",
) -> Path:
    source = ROOT / "rust-backend/staging/nginx"
    reference = f"proxy_set_header Host $http_host; proxy_pass http://127.0.0.1:{django_port};"
    maps, routes = "", ""
    if pilot:
        configs = [base, f"localized-{base}"] if localized else [base]
        maps = "\n".join(
            (source / f"{name}-map.conf").read_text(encoding="utf-8") for name in configs
        )
        proxy_path = ROOT / "puppet/zulip/files/nginx/zulip-include-common/proxy"
        proxy = (
            proxy_path.read_text(encoding="utf-8")
            .replace("$trusted_x_forwarded_proto", "$scheme")
            .replace("$trusted_remote_addr", "$remote_addr")
            .replace("$x_proxy_misconfiguration", "0")
        )
        routes = (
            "\n".join(
                (source / f"{name}-routes.conf").read_text(encoding="utf-8") for name in configs
            )
            .replace("include /etc/nginx/zulip-include/proxy;", proxy)
            .replace("include uwsgi_params;", reference)
            .replace("127.0.0.1:9997", f"127.0.0.1:{rust_port}")
        )
    config = root / "nginx.conf"
    config.write_text(
        f"""
daemon off;
error_log stderr;
pid "{root}/nginx.pid";
events {{}}
http {{
    access_log off;
    client_body_temp_path "{root}/client";
    proxy_temp_path "{root}/proxy";
    fastcgi_temp_path "{root}/fastcgi";
    uwsgi_temp_path "{root}/uwsgi";
    scgi_temp_path "{root}/scgi";
    {maps}
    server {{
        listen 127.0.0.1:{tls_port} ssl;
        server_name {HOST};
        ssl_certificate "{root}/cert.pem";
        ssl_certificate_key "{root}/key.pem";
        {routes}
        location / {{ {reference} }}
    }}
}}
""",
        encoding="utf-8",
    )
    return config


def make_certificate(root: Path, openssl: str) -> ssl.SSLContext:
    subprocess.run(
        [
            openssl,
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=127.0.0.1",
            "-addext",
            "subjectAltName=IP:127.0.0.1",
            "-out",
            str(root / "cert.pem"),
            "-keyout",
            str(root / "key.pem"),
        ],
        check=True,
        capture_output=True,
        timeout=15,
    )
    return ssl.create_default_context(cafile=str(root / "cert.pem"))


def compare_redirects(
    redirects: list[URLRedirect],
    django_port: int,
    rust_port: int,
    tls_port: int,
    tls: ssl.SSLContext,
    prefixes: tuple[str, ...],
) -> int:
    cases = 0
    for entry, prefix, language, method, suffix in product(
        redirects,
        prefixes,
        ("en", "fr", "fa"),
        ("GET", "HEAD"),
        ("", "?source=x%2F&repeated=1&repeated=2"),
    ):
        route = prefix + entry.old_url + suffix
        expected = request(django_port, route, language=language, method=method)
        assert (expected.status, expected.body, expected.headers[0]) == (
            301,
            b"",
            entry.new_url,
        ), expected
        expected = replace(expected, django=False)
        direct = request(rust_port, INTERNAL + route, language=language, method=method)
        proxy = request(tls_port, route, language=language, method=method, tls=tls)
        assert direct == proxy == expected, (method, route, language, expected, direct, proxy)
        cases += 2
    return cases


def compare_fallbacks(
    route: str,
    crossmode: str,
    django_port: int,
    tls_port: int,
    tls: ssl.SSLContext,
    *,
    localized: bool,
) -> int:
    cases: list[tuple[str, str, dict[str, str]]] = [
        (crossmode, "GET", {}),
        (route, "POST", {}),
        (route, "HEAD", {"Cookie": "django_language=fr"}),
        (route, "GET", {"Authorization": "fixture"}),
        (route, "GET", {"Host": "other.testserver"}),
        ("/fa" + route, "GET", {}),
        (f"/%{ord(route[1]):02x}{route[2:]}", "GET", {}),
    ]
    if localized:
        cases += [
            ("/FR" + route, "GET", {}),
            ("/fr/apps/", "GET", {}),
            ("/pt-br" + route, "POST", {}),
            ("/fr" + route, "GET", {"Cookie": "django_language=fa"}),
            ("/fr" + route, "GET", {"Authorization": "fixture"}),
        ]
    for fallback_path, method, headers in cases:
        expected = request(django_port, fallback_path, method=method, extra=headers)
        actual = request(tls_port, fallback_path, method=method, extra=headers, tls=tls)
        assert expected == actual and actual.django, (method, fallback_path, expected, actual)
    return len(cases)


def compare_localized_sso(
    django_port: int, rust_port: int, tls_port: int, tls: ssl.SSLContext
) -> None:
    queries = (
        "",
        "?next=%2F&flag&next=%23narrow%2F5&value=~%2A%2B+%2F",
        "?text=%E2%9C%93&invalid=%FF&emoji=%F0%9F%91%8B",
    )
    cases = 0
    for code, method, query in product(LOCALIZED_LANGUAGES, ("GET", "HEAD"), queries):
        route = f"/{code}{SSO_START}{query}"
        expected = request(django_port, route, language="fa", method=method)
        assert expected.status == 302 and expected.body == b""
        assert expected.headers[0] is not None and expected.headers[0].startswith(SSO_CALLBACK)
        assert expected.headers[2:] == (code, "Cookie"), expected
        expected = replace(expected, django=False)
        direct = request(rust_port, SSO_INTERNAL + route, language="fa", method=method)
        proxy = request(tls_port, route, language="fa", method=method, tls=tls)
        assert direct == proxy == expected, (method, route, expected, direct, proxy)
        cases += 2

    route = f"/fr{SSO_START}"
    fallbacks = (
        (route, "GET", {"User-Agent": "ZulipElectron/5.0.0"}),
        (route, "HEAD", {"Cookie": "django_language=fa"}),
        (route, "GET", {"Authorization": "fixture"}),
        (route, "GET", {"Host": "other.testserver"}),
        (route, "POST", {}),
        (f"/fa{SSO_START}", "GET", {}),
        (f"/fr{SSO_CALLBACK}", "GET", {}),
        (f"/%66r{SSO_START}", "GET", {}),
    )
    for fallback_path, method, headers in fallbacks:
        expected = request(django_port, fallback_path, method=method, extra=headers)
        actual = request(tls_port, fallback_path, method=method, extra=headers, tls=tls)
        assert expected == actual and actual.django, (method, fallback_path, expected, actual)
    for fallback_path, method, headers in fallbacks:
        direct = request(rust_port, SSO_INTERNAL + fallback_path, method=method, extra=headers)
        assert direct.status == 501 and direct.fallback == "@zulip_django_remote_sso_start", direct
    print(
        f"localized REMOTE_USER: {cases} HTTP/TLS comparisons and {len(fallbacks)} Django fallbacks"
    )
    report_redirect_timings(django_port, rust_port, tls_port, tls, route, SSO_INTERNAL + route)


def report_redirect_timings(
    django_port: int,
    rust_port: int,
    tls_port: int,
    tls: ssl.SSLContext,
    route: str,
    internal_route: str,
    *,
    headers: dict[str, str] | None = None,
) -> None:
    timings: dict[str, list[float]] = {"Django": [], "Rust": [], "nginx TLS": []}
    for _ in range(20):
        for label, port, request_path, context in (
            ("Django", django_port, route, None),
            ("Rust", rust_port, internal_route, None),
            ("nginx TLS", tls_port, route, tls),
        ):
            start = time.perf_counter()
            result = request(port, request_path, extra=headers, tls=context)
            timings[label].append((time.perf_counter() - start) * 1000)
            assert result.status == 302, result
    print(
        "Median of 20 HTTP redirects: "
        + ", ".join(f"{label} {median(samples):.3f} ms" for label, samples in timings.items())
    )


def run_localized_sso(
    root: Path, binary: Path, nginx: str, tls: ssl.SSLContext, env: dict[str, str]
) -> None:
    with django_server("remote-user", []) as django_port:
        rust_port, tls_port = unused_port(), unused_port()
        rust_command = [str(binary), f"127.0.0.1:{rust_port}"]
        config = nginx_config(
            root,
            tls_port,
            django_port,
            rust_port,
            pilot=True,
            localized=True,
            base="remote-sso-start",
        )
        proxy_command = [nginx, "-p", str(root), "-c", str(config)]
        subprocess.run([*proxy_command, "-t"], check=True, env=env, timeout=10)
        sso_env = {
            **env,
            "ZULIP_RUST_LOCALIZED_REMOTE_SSO_START_ORIGIN": f"https://{HOST}",
            "ZULIP_RUST_LOCALIZED_REMOTE_SSO_START_LANGUAGES": ",".join(LOCALIZED_LANGUAGES),
        }
        routes = [f"/{language}{SSO_START}" for language in LOCALIZED_LANGUAGES]
        with service(rust_command, rust_port, root / "rust.log", sso_env):
            with service(proxy_command, tls_port, root / "nginx.log", env):
                compare_localized_sso(django_port, rust_port, tls_port, tls)

            nginx_config(
                root, tls_port, django_port, rust_port, pilot=True, base="remote-sso-start"
            )
            with service(proxy_command, tls_port, root / "nginx.log", env):
                for route in routes:
                    assert request(tls_port, route, tls=tls) == request(django_port, route)
                assert not request(tls_port, SSO_START, tls=tls).django

        nginx_config(
            root,
            tls_port,
            django_port,
            rust_port,
            pilot=True,
            localized=True,
            base="remote-sso-start",
        )
        with (
            service(rust_command, rust_port, root / "rust.log", env),
            service(proxy_command, tls_port, root / "nginx.log", env),
        ):
            for route in routes:
                direct = request(rust_port, SSO_INTERNAL + route)
                assert direct.status == 501 and direct.fallback == "@zulip_django_remote_sso_start"
                assert request(tls_port, route, tls=tls) == request(django_port, route)
        print("Localized REMOTE_USER rollback preserves Django routing")


def compare_root_password_reset(
    django_port: int, rust_port: int, tls_port: int, tls: ssl.SSLContext
) -> None:
    count = 0
    for prefix, host, method, language, query in product(
        ("", *(f"/{code}" for code in LOCALIZED_LANGUAGES)),
        ROOT_HOSTS,
        ("GET", "HEAD"),
        ("", "en-US,en;q=0.9", "fr", "pt-br"),
        ("", "?next=%2F&next=%2Fa&flag"),
    ):
        route = prefix + RESET + query
        headers = {"Host": host}
        expected = request(django_port, route, language=language, method=method, extra=headers)
        assert (expected.status, expected.body, expected.headers[0]) == (
            302,
            b"",
            "/accounts/go/?next=%2Faccounts%2Fpassword%2Freset%2F",
        ), expected
        if prefix:
            assert expected.headers[2:] == (prefix[1:], "Cookie"), expected
        expected = replace(expected, django=False)
        direct = request(
            rust_port, RESET_INTERNAL + route, language=language, method=method, extra=headers
        )
        proxied = request(tls_port, route, language=language, method=method, extra=headers, tls=tls)
        assert direct == proxied == expected, (method, route, expected, direct, proxied)
        count += 2
    fallbacks = (
        (RESET, "GET", {"Host": HOST}),
        (RESET, "POST", {"Host": ROOT_HOSTS[0]}),
        (RESET, "GET", {"Host": ROOT_HOSTS[0], "Cookie": "django_language=fr"}),
        (RESET, "HEAD", {"Host": ROOT_HOSTS[1], "Authorization": "fixture"}),
        (RESET, "GET", {"Host": ROOT_HOSTS[0], "User-Agent": "ZulipElectron/5.0.0"}),
        ("/en" + RESET, "GET", {"Host": ROOT_HOSTS[0]}),
        ("/fr" + RESET, "GET", {"Host": HOST}),
        ("/fr" + RESET, "POST", {"Host": ROOT_HOSTS[0]}),
        ("/pt-br" + RESET, "HEAD", {"Host": ROOT_HOSTS[1], "Cookie": "django_language=fr"}),
        ("/fr" + RESET, "GET", {"Host": ROOT_HOSTS[0], "Authorization": "fixture"}),
        ("/fr" + RESET, "GET", {"Host": ROOT_HOSTS[0], "User-Agent": "ZulipElectron/5.0.0"}),
        ("/%66r" + RESET, "GET", {"Host": ROOT_HOSTS[0]}),
        (RESET + "done/", "GET", {"Host": ROOT_HOSTS[0]}),
        (RESET + "fixture/opaque-token/", "GET", {"Host": ROOT_HOSTS[0]}),
        ("/%61ccounts/password/reset/", "GET", {"Host": ROOT_HOSTS[0]}),
    )
    for route, method, headers in fallbacks:
        expected = request(django_port, route, method=method, extra=headers)
        proxied = request(tls_port, route, method=method, extra=headers, tls=tls)
        assert expected == proxied and proxied.django, (method, route, expected, proxied)
        if route.endswith(RESET):
            direct = request(rust_port, RESET_INTERNAL + route, method=method, extra=headers)
            assert direct.status == 501 and direct.fallback == "@zulip_django_root_password_reset"
    print(
        f"root password reset: {count} HTTP/TLS comparisons and {len(fallbacks)} Django fallbacks"
    )
    report_redirect_timings(
        django_port,
        rust_port,
        tls_port,
        tls,
        f"/{LOCALIZED_LANGUAGES[0]}{RESET}",
        f"{RESET_INTERNAL}/{LOCALIZED_LANGUAGES[0]}{RESET}",
        headers={"Host": ROOT_HOSTS[0]},
    )


def run_root_password_reset(
    root: Path, binary: Path, nginx: str, tls: ssl.SSLContext, env: dict[str, str]
) -> None:
    with django_server("root-password-reset", []) as django_port:
        rust_port, tls_port = unused_port(), unused_port()
        rust_command = [str(binary), f"127.0.0.1:{rust_port}"]
        config = nginx_config(
            root,
            tls_port,
            django_port,
            rust_port,
            pilot=True,
            localized=True,
            base="root-password-reset",
        )
        proxy_command = [nginx, "-p", str(root), "-c", str(config)]
        subprocess.run([*proxy_command, "-t"], check=True, env=env, timeout=10)
        reset_env = {
            **env,
            "ZULIP_RUST_ROOT_PASSWORD_RESET_ORIGINS": ",".join(
                f"https://{host}" for host in ROOT_HOSTS
            ),
        }
        localized_env = {
            **reset_env,
            "ZULIP_RUST_ROOT_PASSWORD_RESET_LANGUAGES": ",".join(LOCALIZED_LANGUAGES),
        }
        with service(rust_command, rust_port, root / "rust.log", localized_env):
            with service(proxy_command, tls_port, root / "nginx.log", env):
                compare_root_password_reset(django_port, rust_port, tls_port, tls)

            nginx_config(
                root, tls_port, django_port, rust_port, pilot=True, base="root-password-reset"
            )
            with service(proxy_command, tls_port, root / "nginx.log", env):
                for host in ROOT_HOSTS:
                    headers = {"Host": host}
                    for code in LOCALIZED_LANGUAGES:
                        prefixed = f"/{code}{RESET}"
                        assert request(tls_port, prefixed, tls=tls, extra=headers) == request(
                            django_port, prefixed, extra=headers
                        )
                    assert not request(tls_port, RESET, tls=tls, extra=headers).django

            nginx_config(root, tls_port, django_port, rust_port, pilot=False)
            with service(proxy_command, tls_port, root / "nginx.log", env):
                for host in ROOT_HOSTS:
                    headers = {"Host": host}
                    assert request(tls_port, RESET, tls=tls, extra=headers) == request(
                        django_port, RESET, extra=headers
                    )

        nginx_config(
            root,
            tls_port,
            django_port,
            rust_port,
            pilot=True,
            localized=True,
            base="root-password-reset",
        )
        with (
            service(rust_command, rust_port, root / "rust.log", reset_env),
            service(proxy_command, tls_port, root / "nginx.log", env),
        ):
            for host in ROOT_HOSTS:
                headers = {"Host": host}
                for code in LOCALIZED_LANGUAGES:
                    prefixed = f"/{code}{RESET}"
                    direct = request(rust_port, RESET_INTERNAL + prefixed, extra=headers)
                    assert (
                        direct.status == 501
                        and direct.fallback == "@zulip_django_root_password_reset"
                    )
                    assert request(tls_port, prefixed, tls=tls, extra=headers) == request(
                        django_port, prefixed, extra=headers
                    )
                assert not request(tls_port, RESET, tls=tls, extra=headers).django
        with (
            service(rust_command, rust_port, root / "rust.log", env),
            service(proxy_command, tls_port, root / "nginx.log", env),
        ):
            for host in ROOT_HOSTS:
                headers = {"Host": host}
                for route in (RESET, *(f"/{code}{RESET}" for code in LOCALIZED_LANGUAGES)):
                    direct = request(rust_port, RESET_INTERNAL + route, extra=headers)
                    assert (
                        direct.status == 501
                        and direct.fallback == "@zulip_django_root_password_reset"
                    )
                    assert request(tls_port, route, tls=tls, extra=headers) == request(
                        django_port, route, extra=headers
                    )
        print("Root password reset rollback preserves Django routing")


def run(root: Path, binary: Path, nginx: str, openssl: str) -> None:
    env = {name: value for name, value in os.environ.items() if not name.startswith("ZULIP_RUST_")}
    rust_env = {**env, "ZULIP_LOCALE_DIR": str(ROOT / "locale")}
    tls = make_certificate(root, openssl)

    for mode, redirects, crossmode in (
        ("corporate", LANDING_PAGE_REDIRECTS, "/apps/"),
        ("self-hosted", SELF_HOSTED_LANDING_PAGE_REDIRECTS, "/try-zulip/"),
    ):
        with django_server(mode, redirects) as django_port:
            rust_port = unused_port()
            localized = mode == "corporate"
            rust_command = [str(binary), f"127.0.0.1:{rust_port}"]
            pilot_env = {
                **rust_env,
                "ZULIP_RUST_DEPLOYMENT_REDIRECT_ORIGIN": f"https://{HOST}",
                "ZULIP_RUST_DEPLOYMENT_REDIRECT_MODE": mode,
            }
            if localized:
                pilot_env["ZULIP_RUST_DEPLOYMENT_REDIRECT_LANGUAGES"] = ",".join(
                    LOCALIZED_LANGUAGES
                )
            with service(rust_command, rust_port, root / "rust.log", pilot_env):
                tls_port = unused_port()
                config = nginx_config(
                    root, tls_port, django_port, rust_port, pilot=True, localized=localized
                )
                proxy_command = [nginx, "-p", str(root), "-c", str(config)]
                subprocess.run([*proxy_command, "-t"], check=True, env=env, timeout=10)
                with service(proxy_command, tls_port, root / "nginx.log", env):
                    prefixes = (
                        ("", *(f"/{code}" for code in LOCALIZED_LANGUAGES)) if localized else ("",)
                    )
                    parity = compare_redirects(
                        redirects, django_port, rust_port, tls_port, tls, prefixes
                    )
                    fallback = compare_fallbacks(
                        redirects[0].old_url,
                        crossmode,
                        django_port,
                        tls_port,
                        tls,
                        localized=localized,
                    )
                    print(f"{mode}: {parity} HTTP/TLS comparisons and {fallback} Django fallbacks")

                route = redirects[0].old_url
                if localized:
                    nginx_config(root, tls_port, django_port, rust_port, pilot=True)
                    with service(proxy_command, tls_port, root / "nginx.log", env):
                        prefixed = f"/{LOCALIZED_LANGUAGES[0]}{route}"
                        actual = request(tls_port, prefixed, tls=tls)
                        assert actual.django and actual == request(django_port, prefixed)
                        assert not request(tls_port, route, tls=tls).django
                nginx_config(root, tls_port, django_port, rust_port, pilot=False)
                with service(proxy_command, tls_port, root / "nginx.log", env):
                    actual = request(tls_port, route, tls=tls)
                    assert actual.django and actual == request(django_port, route)

    rust_port = unused_port()
    with service([str(binary), f"127.0.0.1:{rust_port}"], rust_port, root / "rust.log", rust_env):
        response = request(rust_port, INTERNAL + "/apps/")
        assert response.status == 501 and response.fallback == "@zulip_django_deployment_redirect"
    print("Nginx rollback and a disabled Rust policy preserve Django routing")
    run_localized_sso(root, binary, nginx, tls, rust_env)
    run_root_password_reset(root, binary, nginx, tls, rust_env)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rust-http", type=Path, required=True)
    parser.add_argument("--nginx", default=shutil.which("nginx"))
    parser.add_argument("--openssl", default=shutil.which("openssl"))
    args = parser.parse_args()
    if args.nginx is None or args.openssl is None:
        parser.error("nginx and openssl are required")
    settings.configure(
        SECRET_KEY="local-deployment-redirect-replay",
        ALLOWED_HOSTS=[".testserver"],
        LANGUAGES=[
            ("en", "English"),
            ("fr", "French"),
            ("fa", "Persian"),
            ("pt-br", "Portuguese (Brazil)"),
        ],
        LANGUAGE_CODE="en",
        SESSION_ENGINE="django.contrib.sessions.backends.signed_cookies",
        MIDDLEWARE=[
            "django.contrib.sessions.middleware.SessionMiddleware",
            "django.middleware.locale.LocaleMiddleware",
            "__main__.mark_django",
        ],
    )
    django.setup()
    with TemporaryDirectory(prefix="zulip-deployment-redirects-") as directory:
        run(Path(directory), args.rust_http.resolve(strict=True), args.nginx, args.openssl)


if __name__ == "__main__":
    main()

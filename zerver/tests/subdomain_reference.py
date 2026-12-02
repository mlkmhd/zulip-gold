"""Capture the existing public response contract from a disposable Django test DB."""

import json
from pathlib import Path
from tempfile import TemporaryDirectory

from django.conf import settings
from django.core.management import call_command
from django.db import connection
from django.test import Client


def capture(path: Path) -> None:
    assert settings.TEST_SUITE and not settings.PRODUCTION
    with connection.cursor() as cursor:
        cursor.execute(
            "SELECT inet_server_addr(), current_database(), current_setting('listen_addresses')"
        )
        address, database, listen = cursor.fetchone()
        assert address is None and database == "restored_current" and listen == ""

    def probe(
        client: Client,
        method: str,
        route: str,
        language: str,
        cookie: str | None = None,
    ) -> dict[str, object]:
        if cookie is not None:
            client.cookies[settings.LANGUAGE_COOKIE_NAME] = cookie
        response = client.generic(method, route, HTTP_ACCEPT_LANGUAGE=language)
        client.cookies.clear()
        return {
            "method": method,
            "language": language,
            "cookie": f"{settings.LANGUAGE_COOKIE_NAME}={cookie}" if cookie is not None else None,
            "path": route,
            "status": response.status_code,
            "body": response.content.decode(),
            "headers": {
                key: response.headers.get(key)
                for key in ("Content-Type", "Content-Language", "Content-Length", "Vary", "Allow")
            },
        }

    cases: list[dict[str, object]] = []
    client = Client()
    for prefix in ("/api/v1", "/json"):
        for name in (
            "zulip",
            "zulgold-free-name",
            "ab",
            "Ab",
            "-synthetic",
            "current-auth",
            "streams",
        ):
            route = f"{prefix}/realm/subdomain/{name}"
            for method, language in (("GET", "en"), ("GET", "fr"), ("HEAD", "fr")):
                cases.append(probe(client, method, route, language))
        route = f"{prefix}/realm/subdomain/zulip"
        cases.append(probe(client, "OPTIONS", route, "fr"))
        cases.append(probe(client, "GET", route, "en", "fr"))
    with TemporaryDirectory(dir=path.parent) as directory:
        policy_file = Path(directory) / "policy.json"
        call_command("export_rust_subdomain_policy", policy_file)
        policy = json.loads(policy_file.read_bytes())
    path.write_text(
        json.dumps(
            {
                "host": "testserver",
                "policy": policy,
                "cases": cases,
            }
        ),
        encoding="utf-8",
    )

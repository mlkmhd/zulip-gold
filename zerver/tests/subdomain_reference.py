"""Capture the existing public response contract from a disposable Django test DB."""

import json
from pathlib import Path

from django.conf import settings
from django.db import connection
from django.test import Client

from zerver.lib.name_restrictions import GENERIC_RESERVED_SUBDOMAINS, ZULIP_RESERVED_SUBDOMAINS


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
    path.write_text(
        json.dumps(
            {
                "host": "testserver",
                "policy": {
                    "root_landing_page": settings.ROOT_DOMAIN_LANDING_PAGE,
                    "social_auth_name": settings.SOCIAL_AUTH_SUBDOMAIN,
                    "self_hosting_management_name": settings.SELF_HOSTING_MANAGEMENT_SUBDOMAIN,
                    "corporate": settings.CORPORATE_ENABLED,
                    "zulip_names": sorted(ZULIP_RESERVED_SUBDOMAINS),
                    "generic_names": sorted(GENERIC_RESERVED_SUBDOMAINS),
                },
                "cases": cases,
            }
        ),
        encoding="utf-8",
    )

"""Capture the public login flags from the real Django endpoint and test DB."""

import json
from pathlib import Path

from django.conf import settings
from django.db import connection
from django.test import Client, override_settings

from zerver.models import Realm
from zerver.models.realms import RealmAuthenticationMethod, supported_auth_backends
from zproject.backends import AUTH_BACKEND_NAME_MAP, EmailAuthBackend


class ReferenceEmailSubclass(EmailAuthBackend):
    pass


def capture(path: Path, *, after_change: bool) -> None:
    assert settings.TEST_SUITE and not settings.PRODUCTION
    with connection.cursor() as cursor:
        cursor.execute(
            "SELECT inet_server_addr(), current_database(), current_setting('listen_addresses')"
        )
        assert cursor.fetchone() == (None, "restored_current", "")

    realm = Realm.objects.get(string_id="zulip")
    RealmAuthenticationMethod.objects.filter(realm=realm).delete()
    RealmAuthenticationMethod.objects.bulk_create(
        [
            RealmAuthenticationMethod(realm=realm, name=name)
            for name in (("Email",) if after_change else ("Email", "LDAP"))
        ]
    )
    cases = []
    for subdomain, landing, backends in (
        ("", False, ("EmailAuthBackend", "ZulipLDAPAuthBackend")),
        ("", True, ("EmailAuthBackend",)),
        ("zulip", False, ("EmailAuthBackend", "ZulipLDAPAuthBackend")),
        ("zephyr", False, ("EmailAuthBackend", "ZulipLDAPAuthBackend")),
        ("missing-synthetic", False, ("EmailAuthBackend",)),
        ("", False, ("ReferenceEmailSubclass",)),
        ("zulip", False, ("ReferenceEmailSubclass",)),
    ):
        paths = [
            f"zerver.tests.public_settings_reference.{name}"
            if name == "ReferenceEmailSubclass"
            else f"zproject.backends.{name}"
            for name in backends
        ]
        with override_settings(
            ROOT_DOMAIN_LANDING_PAGE=landing,
            AUTHENTICATION_BACKENDS=paths,
            LDAP_EMAIL_ATTR="mail",
        ):
            active = supported_auth_backends()
            methods = [
                {
                    "name": name,
                    "root_supported": any(isinstance(item, cls) for item in active),
                    "realm_supported": any(type(item) is cls for item in active),
                }
                for name, cls in AUTH_BACKEND_NAME_MAP.items()
            ]
            response = Client().get(
                "/api/v1/server_settings",
                HTTP_HOST=Realm.host_for_subdomain(subdomain),
                HTTP_USER_AGENT="ZulipInvalid",
                HTTP_ACCEPT_LANGUAGE="en",
            )
            data = response.json()
            projected = None
            if response.status_code == 200:
                projected = {
                    "authentication_methods": list(data["authentication_methods"].items()),
                    "email_auth_enabled": data["email_auth_enabled"],
                    "require_email_format_usernames": data["require_email_format_usernames"],
                    "realm_id": Realm.objects.filter(string_id=subdomain)
                    .values_list("id", flat=True)
                    .first(),
                }
            else:
                assert response.status_code == 400
            cases.append(
                {
                    "subdomain": subdomain,
                    "policy": {
                        "root_landing_page": settings.ROOT_DOMAIN_LANDING_PAGE,
                        "ldap_allows_non_email_usernames": bool(
                            settings.LDAP_EMAIL_ATTR or settings.LDAP_APPEND_DOMAIN
                        ),
                        "methods": methods,
                    },
                    "status": response.status_code,
                    "error": data["msg"] if projected is None else None,
                    "flags": projected,
                }
            )
    path.write_text(json.dumps(cases), encoding="utf-8")

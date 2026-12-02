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


def capture_branding(path: Path, *, stage: str) -> None:
    from unittest.mock import patch

    from django.contrib.staticfiles.storage import staticfiles_storage
    from django.core.cache import cache

    from zerver.lib.realm_description import _DEFAULT_REALM_DESCRIPTION, markdown_version
    from zerver.lib.upload.s3 import S3UploadBackend
    from zerver.models import Stream

    assert settings.TEST_SUITE and not settings.PRODUCTION
    with connection.cursor() as cursor:
        cursor.execute(
            "SELECT inet_server_addr(), current_database(), current_setting('listen_addresses')"
        )
        assert cursor.fetchone() == (None, "restored_current", "")

    realm = Realm.objects.get(string_id="zulip")
    realm.name = "Current Public Branding"
    realm.icon_source = "U" if stage in {"local", "s3"} else "G"
    realm.icon_version = 29
    realm.rendered_description = "" if stage == "default" else "<p>Public fixture description</p>"
    realm.rendered_description_version = markdown_version
    realm.enable_spectator_access = True
    if stage == "limited":
        realm.plan_type = Realm.PLAN_TYPE_LIMITED
    else:
        realm.plan_type = Realm.PLAN_TYPE_SELF_HOSTED
    realm.save()
    Stream.objects.filter(realm=realm).update(is_web_public=False)
    stream = Stream.objects.filter(realm=realm).order_by("id").first()
    assert stream is not None
    Stream.objects.filter(id=stream.id).update(
        is_web_public=True, invite_only=False, history_public_to_subscribers=True, deactivated=True
    )
    cache.clear()

    public_prefix = "https://static.example.invalid/icons/" if stage == "s3" else None
    s3 = object.__new__(S3UploadBackend)
    if public_prefix is not None:
        s3.public_upload_url_base = public_prefix
    cases = []
    use_gravatar = stage == "gravatar"
    for host, web_public in (
        ("testserver", True),
        ("alt.example.test", True),
        ("alt.example.test", False),
    ):
        with override_settings(
            ALLOWED_HOSTS=["testserver", ".testserver", "alt.example.test"],
            EXTERNAL_HOST="testserver",
            ROOT_DOMAIN_LANDING_PAGE=False,
            REALM_HOSTS={"zulip": "alt.example.test"},
            ENABLE_GRAVATAR=use_gravatar,
            DEFAULT_AVATAR_URI=None,
            WEB_PUBLIC_STREAMS_ENABLED=web_public,
        ):
            original = "zerver.lib.realm_icon.get_uploaded_realm_icon_url"
            if public_prefix is not None:
                with patch(original, s3.get_realm_icon_url):
                    response = Client().get("/api/v1/server_settings", HTTP_HOST=host)
            else:
                response = Client().get("/api/v1/server_settings", HTTP_HOST=host)
            assert response.status_code == 200
            data = response.json()
            projected = {
                key: data.get(key)
                for key in (
                    "realm_url",
                    "realm_name",
                    "realm_icon",
                    "realm_description",
                    "realm_web_public_access_enabled",
                )
            }
            if host == "testserver":
                assert projected["realm_name"] is None
            else:
                assert projected["realm_name"] == realm.name
                assert projected["realm_web_public_access_enabled"] == (
                    web_public and stage != "limited"
                )
            outcome = (
                "RenderInDjango"
                if stage == "stale" and host != "testserver"
                else {"Available": projected}
            )
            cases.append(
                {
                    "realm_id": None if host == "testserver" else realm.id,
                    "policy": {
                        "root_domain_uri": settings.ROOT_DOMAIN_URI,
                        "external_host": settings.EXTERNAL_HOST,
                        "external_uri_scheme": settings.EXTERNAL_URI_SCHEME,
                        "realm_hosts": settings.REALM_HOSTS,
                        "markdown_version": markdown_version,
                        "default_description": _DEFAULT_REALM_DESCRIPTION,
                        "web_public_streams_enabled": web_public,
                        "limited_plan": Realm.PLAN_TYPE_LIMITED,
                        "enable_gravatar": use_gravatar,
                        "default_icon_url": staticfiles_storage.url("images/default-avatar.png")
                        + "?version=0",
                        "public_upload_base": public_prefix,
                    },
                    "outcome": outcome,
                }
            )
    if stage == "stale":
        Realm.objects.filter(id=realm.id).update(rendered_description_version=markdown_version - 1)
    path.write_text(json.dumps(cases), encoding="utf-8")


def capture_providers(path: Path, *, after_change: bool) -> None:
    from zerver.lib.rust_public_settings import export_external_provider_catalog

    assert settings.TEST_SUITE and not settings.PRODUCTION
    with connection.cursor() as cursor:
        cursor.execute(
            "SELECT inet_server_addr(), current_database(), current_setting('listen_addresses')"
        )
        assert cursor.fetchone() == (None, "restored_current", "")

    backend_paths = [
        f"zproject.backends.{name}"
        for name in (
            "EmailAuthBackend",
            "GitHubAuthBackend",
            "SAMLAuthBackend",
            "GenericOpenIdConnectBackend",
        )
    ]
    for subdomain in ("zulip", "zephyr"):
        realm = Realm.objects.get(string_id=subdomain)
        RealmAuthenticationMethod.objects.filter(realm=realm).delete()
        methods = ["Email", "GitHub", "SAML", "OpenID Connect"]
        if after_change and subdomain == "zephyr":
            methods.remove("OpenID Connect")
        RealmAuthenticationMethod.objects.bulk_create(
            [RealmAuthenticationMethod(realm=realm, name=name) for name in methods]
        )
    cases = []
    with override_settings(
        ROOT_DOMAIN_LANDING_PAGE=False,
        AUTHENTICATION_BACKENDS=backend_paths,
        SOCIAL_AUTH_SAML_ENABLED_IDPS={
            "one": {"display_name": "SAML عمومی", "secret": "sensitive-witness"},
            "two": {"display_name": "SAML limited", "limit_to_subdomains": ["zephyr"]},
            "nobody": {"limit_to_subdomains": []},
        },
        SOCIAL_AUTH_OIDC_ENABLED_IDPS={
            "one": {"display_name": "OIDC عمومی", "secret": "sensitive-witness"},
            "two": {"display_name": "OIDC limited", "limit_to_subdomains": ["zephyr"]},
            "nobody": {"limit_to_subdomains": []},
        },
    ):
        active = supported_auth_backends()
        policy = {
            "root_landing_page": settings.ROOT_DOMAIN_LANDING_PAGE,
            "ldap_allows_non_email_usernames": False,
            "methods": [
                {
                    "name": name,
                    "root_supported": any(isinstance(item, cls) for item in active),
                    "realm_supported": any(type(item) is cls for item in active),
                }
                for name, cls in AUTH_BACKEND_NAME_MAP.items()
            ],
        }
        catalog = export_external_provider_catalog()
        assert "sensitive-witness" not in json.dumps(catalog)
        assert all(
            set(entry["advertisement"])
            == {"name", "display_name", "display_icon", "login_url", "signup_url"}
            for entry in catalog
        )
        for subdomain in ("", "zulip", "zephyr"):
            response = Client().get(
                "/api/v1/server_settings", HTTP_HOST=Realm.host_for_subdomain(subdomain)
            )
            assert response.status_code == 200
            expected = response.json()["external_authentication_methods"]
            names = [entry["name"] for entry in expected]
            assert "saml:one" in names and "github" in names
            assert ("saml:two" in names) == (subdomain == "zephyr")
            assert ("oidc:two" in names) == (subdomain == "zephyr" and not after_change)
            cases.append(
                {
                    "subdomain": subdomain,
                    "policy": policy,
                    "catalog": catalog,
                    "expected": expected,
                }
            )
    path.write_text(json.dumps(cases), encoding="utf-8")


def capture_policy(path: Path, *, push: bool) -> None:
    from django.core.management import call_command

    assert settings.TEST_SUITE and not settings.PRODUCTION
    with connection.cursor() as cursor:
        cursor.execute(
            "SELECT inet_server_addr(), current_database(), current_setting('listen_addresses')"
        )
        assert cursor.fetchone() == (None, "restored_current", "")

    bundle = path.with_suffix(".policy.json")
    with override_settings(
        ROOT_DOMAIN_LANDING_PAGE=False,
        ROOT_SUBDOMAIN_ALIASES=["www", "entry"],
        ZULIP_SERVICE_PUSH_NOTIFICATIONS=push,
        ZULIP_ORG_ID="00000000-0000-0000-0000-000000000001",
        ZULIP_ORG_KEY="secret-policy-test-witness",
    ):
        call_command("export_rust_public_settings", bundle)
        call_command("export_rust_public_settings", bundle)
        response = Client().get("/api/v1/server_settings", HTTP_HOST=Realm.host_for_subdomain(""))
        assert response.status_code == 200
        assert response.json()["push_notifications_enabled"] is push
        assert bundle.stat().st_mode & 0o777 == 0o600
        assert b"secret-policy-test-witness" not in bundle.read_bytes()
        assert b"00000000-0000-0000-0000-000000000001" not in bundle.read_bytes()
        assert set(bundle.parent.glob("tmp*")) == set()
        path.write_text(json.dumps(response.json()), encoding="utf-8")


def capture_wire(path: Path, *, landing: bool) -> None:
    from django.core.management import call_command

    assert settings.TEST_SUITE and not settings.PRODUCTION
    with connection.cursor() as cursor:
        cursor.execute(
            "SELECT inet_server_addr(), current_database(), current_setting('listen_addresses')"
        )
        assert cursor.fetchone() == (None, "restored_current", "")

    with override_settings(ROOT_DOMAIN_LANDING_PAGE=landing):
        call_command("export_rust_public_settings", path.with_suffix(".policy.json"))
        cases = []
        for subdomain, agent, language in (
            ("", None, "en"),
            ("", "ZulipInvalid/1.0", "fr"),
            ("zulip", "ZulipInvalid", "en"),
            ("zulip", "ZulipMobile/14.0 (Android)", "en"),
            ("zulip", "", "fr"),
            ("unknown-fixture", "ZulipTerminal/1.0", "fr"),
        ):
            for method in ("GET", "HEAD"):
                headers = {"HTTP_ACCEPT_LANGUAGE": language}
                if agent is not None:
                    headers["HTTP_USER_AGENT"] = agent
                response = Client().generic(
                    method,
                    "/api/v1/server_settings",
                    HTTP_HOST=Realm.host_for_subdomain(subdomain),
                    **headers,
                )
                assert response.status_code in {200, 400}
                cases.append(
                    {
                        "subdomain": subdomain,
                        "agent": agent,
                        "language": language,
                        "method": method,
                        "status": response.status_code,
                        "body": response.content.decode(),
                        "headers": {
                            header: response.headers.get(header)
                            for header in (
                                "Content-Type",
                                "Content-Language",
                                "Content-Length",
                                "Vary",
                                "Allow",
                            )
                        },
                    }
                )
        path.write_text(json.dumps(cases), encoding="utf-8")

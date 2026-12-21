"""Public identity-provider metadata for the standalone settings reader."""

import re
from typing import TypedDict
from urllib.parse import urlsplit

from defusedxml import ElementTree
from defusedxml.common import DefusedXmlException
from django.conf import settings
from django.core.management.base import CommandError
from django.http.request import validate_host
from django.test import Client

from zerver.models import Realm
from zerver.models.realms import supported_auth_backends
from zproject.backends import (
    EXTERNAL_AUTH_METHODS,
    AppleAuthBackend,
    ExternalAuthMethodDictT,
    GenericOpenIdConnectBackend,
    SAMLAuthBackend,
)
from zproject.settings_types import OIDCIdPConfigDict, SAMLIdPConfigDict


class PublicProviderEntry(TypedDict):
    backend: str
    limit_to_subdomains: list[str] | None
    advertisement: ExternalAuthMethodDictT


def export_external_provider_catalog() -> list[PublicProviderEntry]:
    entries: list[PublicProviderEntry] = []
    active = supported_auth_backends()
    for backend in EXTERNAL_AUTH_METHODS:
        if not any(isinstance(item, backend) for item in active):
            continue
        idps: dict[str, SAMLIdPConfigDict] | dict[str, OIDCIdPConfigDict]
        if backend is SAMLAuthBackend:
            idps = settings.SOCIAL_AUTH_SAML_ENABLED_IDPS
            prefix = "saml"
        elif backend is GenericOpenIdConnectBackend:
            idps = settings.SOCIAL_AUTH_OIDC_ENABLED_IDPS
            prefix = "oidc"
        else:
            entries.extend(
                {
                    "backend": backend.auth_backend_name.lower(),
                    "limit_to_subdomains": None,
                    "advertisement": advertisement,
                }
                for advertisement in backend.dict_representation()
            )
            continue

        # Use the same public dictionary renderer, never copy raw IdP settings
        # (which can include private material). The model is not persisted.
        by_host: dict[str | None, dict[str, ExternalAuthMethodDictT]] = {
            None: {item["name"]: item for item in backend.dict_representation()}
        }
        for name, config in idps.items():
            scope = None
            if "limit_to_subdomains" in config:
                configured_scope: object = config["limit_to_subdomains"]
                if not isinstance(configured_scope, (list, tuple)) or not all(
                    isinstance(subdomain, str) for subdomain in configured_scope
                ):
                    raise ValueError(f"Invalid public provider subdomain scope for {prefix}:{name}")
                scope = list(configured_scope)
                if not scope:
                    continue
            host = None if scope is None else scope[0]
            if host not in by_host:
                assert host is not None
                by_host[host] = {
                    item["name"]: item
                    for item in backend.dict_representation(Realm(string_id=host))
                }
            entries.append(
                {
                    "backend": backend.auth_backend_name.lower(),
                    "limit_to_subdomains": scope,
                    "advertisement": by_host[host][f"{prefix}:{name}"],
                }
            )
    return entries


def export_social_auth_start_policy() -> dict[str, object]:
    origin = settings.ROOT_DOMAIN_URI
    if settings.SOCIAL_AUTH_SUBDOMAIN is not None:
        origin = (
            settings.EXTERNAL_URI_SCHEME
            + settings.SOCIAL_AUTH_SUBDOMAIN
            + "."
            + settings.EXTERNAL_HOST
        )
    providers = []
    for backend in ("github", "google", "gitlab", "discord"):
        prefix = f"SOCIAL_AUTH_{backend.upper()}"
        if getattr(settings, f"{prefix}_KEY") and getattr(settings, f"{prefix}_SECRET"):
            providers.append(backend)
    if AppleAuthBackend.check_config():
        providers.append("apple")
    idps = {}
    for backend, configured in (
        (
            "saml",
            settings.SOCIAL_AUTH_SAML_ENABLED_IDPS if SAMLAuthBackend.check_config() else {},
        ),
        (
            "oidc",
            settings.SOCIAL_AUTH_OIDC_ENABLED_IDPS
            if GenericOpenIdConnectBackend.check_config()
            else {},
        ),
    ):
        names = [name for name in configured if re.fullmatch(r"[A-Za-z0-9._-]+", name)]
        if names:
            idps[backend] = names
    result: dict[str, object] = {"origin": origin, "providers": providers}
    if idps:
        result["idps"] = idps
    return result


def export_saml_metadata_policy() -> list[dict[str, str]]:
    origins = [settings.ROOT_DOMAIN_URI]
    if settings.SOCIAL_AUTH_SUBDOMAIN is not None:
        origins.append(
            f"{settings.EXTERNAL_URI_SCHEME}{settings.SOCIAL_AUTH_SUBDOMAIN}.{settings.EXTERNAL_HOST}"
        )
    entries = []
    for origin in dict.fromkeys(origins):
        url = urlsplit(origin)
        if (
            url.scheme != "https"
            or url.hostname is None
            or not validate_host(url.hostname, settings.ALLOWED_HOSTS)
            or url.path
            or url.query
            or url.fragment
            or url.username is not None
            or settings.USE_X_FORWARDED_HOST
            or settings.USE_X_FORWARDED_PORT
            or settings.FORCE_SCRIPT_NAME is not None
        ):
            raise CommandError("SAML metadata requires canonical HTTPS authentication hosts")
        headers = {"Host": url.netloc}
        response = Client().get("/saml/metadata.xml", secure=True, headers=headers)
        repeat = Client().get(
            "/saml/metadata.xml", secure=True, headers={**headers, "User-Agent": "Mozilla/5.0"}
        )
        head = Client().head("/saml/metadata.xml", secure=True, headers=headers)
        if (
            response.status_code != 200
            or repeat.status_code != 200
            or head.status_code != 200
            or response.cookies
            or repeat.cookies
            or head.cookies
            or response.headers != repeat.headers
            or response.headers != head.headers
            or response.content != repeat.content
            or len(response.content) > 64 * 1024
            or {name.lower() for name in response.headers}
            != {"content-type", "content-length", "content-language", "vary"}
            or response.headers.get("Content-Type") != "text/xml"
            or response.headers.get("Vary") != "Accept-Language, Cookie"
        ):
            raise CommandError(f"SAML metadata is unavailable or varies on {url.netloc}")
        try:
            root = ElementTree.fromstring(response.content)
            xml = response.content.decode("utf-8")
        except (DefusedXmlException, ElementTree.ParseError, UnicodeDecodeError) as exc:
            raise CommandError("SAML metadata must be valid UTF-8 XML") from exc
        if (
            root.tag != "{urn:oasis:names:tc:SAML:2.0:metadata}EntityDescriptor"
            or root.find(".//{http://www.w3.org/2000/09/xmldsig#}Signature") is not None
            or any("validUntil" in node.attrib for node in root.iter())
        ):
            raise CommandError("The staged route requires stable, unsigned SAML metadata")
        entries.append(
            {"origin": origin, "default_language": response.headers["Content-Language"], "xml": xml}
        )
    return entries


def export_public_settings_policy(
    *, include_social_auth_start: bool = False, include_saml_metadata: bool = False
) -> dict[str, object]:
    from django.contrib.staticfiles.storage import staticfiles_storage

    from version import API_FEATURE_LEVEL, ZULIP_MERGE_BASE, ZULIP_VERSION
    from zerver.lib.markdown import version as markdown_version
    from zerver.lib.push_notifications import push_notifications_configured
    from zerver.lib.realm_description import _DEFAULT_REALM_DESCRIPTION
    from zerver.lib.upload import get_public_upload_root_url
    from zproject.backends import AUTH_BACKEND_NAME_MAP

    active = supported_auth_backends()
    default_icon = settings.DEFAULT_AVATAR_URI
    if default_icon is None:
        default_icon = staticfiles_storage.url("images/default-avatar.png") + "?version=0"
    policy: dict[str, object] = {
        "format": 1,
        "zulip_version": ZULIP_VERSION,
        "zulip_merge_base": ZULIP_MERGE_BASE,
        "zulip_feature_level": API_FEATURE_LEVEL,
        "push_notifications_enabled": push_notifications_configured(),
        "root_subdomain_aliases": settings.ROOT_SUBDOMAIN_ALIASES,
        "login": {
            "root_landing_page": settings.ROOT_DOMAIN_LANDING_PAGE,
            "ldap_allows_non_email_usernames": bool(
                settings.LDAP_EMAIL_ATTR or settings.LDAP_APPEND_DOMAIN
            ),
            "methods": [
                {
                    "name": name,
                    "root_supported": any(isinstance(item, cls) for item in active),
                    "realm_supported": any(type(item) is cls for item in active),
                }
                for name, cls in AUTH_BACKEND_NAME_MAP.items()
            ],
        },
        "branding": {
            "root_domain_uri": settings.ROOT_DOMAIN_URI,
            "external_host": settings.EXTERNAL_HOST,
            "external_uri_scheme": settings.EXTERNAL_URI_SCHEME,
            "realm_hosts": settings.REALM_HOSTS,
            "markdown_version": markdown_version,
            "default_description": _DEFAULT_REALM_DESCRIPTION,
            "web_public_streams_enabled": settings.WEB_PUBLIC_STREAMS_ENABLED,
            "limited_plan": Realm.PLAN_TYPE_LIMITED,
            "enable_gravatar": settings.ENABLE_GRAVATAR,
            "default_icon_url": default_icon,
            "public_upload_base": get_public_upload_root_url()
            if settings.LOCAL_UPLOADS_DIR is None
            else None,
        },
        "external_providers": export_external_provider_catalog(),
    }
    if include_social_auth_start:
        policy["social_auth_start"] = export_social_auth_start_policy()
    if include_saml_metadata:
        policy["saml_metadata"] = export_saml_metadata_policy()
    return policy

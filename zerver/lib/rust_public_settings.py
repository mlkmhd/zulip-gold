"""Public identity-provider metadata for the standalone settings reader."""

from typing import TypedDict

from django.conf import settings

from zerver.models import Realm
from zerver.models.realms import supported_auth_backends
from zproject.backends import (
    EXTERNAL_AUTH_METHODS,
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
    return {"origin": origin, "providers": providers}


def export_public_settings_policy(*, include_social_auth_start: bool = False) -> dict[str, object]:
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
    return policy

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
                configured_scope = config["limit_to_subdomains"]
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

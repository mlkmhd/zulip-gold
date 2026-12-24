from collections.abc import Callable
from os import environ

from django.conf import settings
from django.contrib.auth.tokens import PasswordResetTokenGenerator
from django.db import connections, router
from django.db.backends.utils import CursorWrapper
from django.utils.http import int_to_base36
from typing_extensions import override

from zerver.lib.native_backend import load_native_contract
from zerver.lib.pysa import mark_sanitized
from zerver.models import Realm, UserProfile

_flag = "ZULIP_RUST_PASSWORD_RESET_TOKEN"
_contract = "PASSWORD_RESET_TOKEN_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_sign: Callable[[bytes, str, str, bytes], str] | None = (
    getattr(_module, "sign_password_reset_payload", None)
    if getattr(_module, _contract, None) == 1
    else None
)
_account_lookup_flag = "ZULIP_RUST_PASSWORD_RESET_ACCOUNT_LOOKUP"
_account_lookup_contract = "PASSWORD_RESET_ACCOUNT_LOOKUP_API"
_account_lookup_backend = (
    load_native_contract(_account_lookup_flag, _account_lookup_contract)
    if environ.get(_account_lookup_flag) == "1"
    else None
)
_find_account_subdomains: Callable[[CursorWrapper, str], list[str]] | None = (
    getattr(_account_lookup_backend, "password_reset_account_subdomains", None)
    if getattr(_account_lookup_backend, _account_lookup_contract, None) == 1
    else None
)


def get_password_reset_account_urls(email: str) -> list[str]:
    if _find_account_subdomains is not None and not router.routers:
        connection = connections[router.db_for_read(UserProfile)]
        if connection.vendor == "postgresql":
            with connection.cursor() as cursor:
                subdomains = _find_account_subdomains(cursor, email)
            return [
                settings.EXTERNAL_URI_SCHEME + mark_sanitized(Realm.host_for_subdomain(subdomain))
                for subdomain in subdomains
            ]

    accounts = (
        UserProfile.objects.filter(delivery_email__iexact=email, is_active=True)
        .select_related("realm")
        .order_by("id")
    )
    return [account.realm.url for account in accounts]


class RustPasswordResetTokenGenerator(PasswordResetTokenGenerator):
    @override
    def _make_token_with_timestamp(
        self, user: UserProfile, timestamp: int, secret: str | bytes
    ) -> str:
        if _sign is None or self.algorithm != "sha256" or not isinstance(secret, str):
            return super()._make_token_with_timestamp(user, timestamp, secret)
        return _sign(
            self.key_salt.encode(),
            secret,
            int_to_base36(timestamp),
            self._make_hash_value(user, timestamp).encode(),
        )


password_reset_token_generator = RustPasswordResetTokenGenerator() if _sign is not None else None

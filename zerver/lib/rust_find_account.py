from collections.abc import Callable
from os import environ
from typing import NamedTuple, TypeAlias, TypedDict

from django.db import connections, router
from django.db.backends.utils import CursorWrapper
from django.db.models import Q
from django.db.models.signals import post_init, pre_init

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import Realm, UserProfile

AccountMatch: TypeAlias = tuple[int, str, str, str]


class LoginAccountMatch(TypedDict):
    realm_id: int
    id: int


class SignupAccountRow(NamedTuple):
    user_id: int
    realm_id: int
    realm_name: str
    full_name: str
    delivery_email: str
    avatar_source: str
    avatar_version: int


_flag = "ZULIP_RUST_FIND_ACCOUNT_MATCHES"
_contract = "FIND_ACCOUNT_MATCHES_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_find_native: Callable[[CursorWrapper, list[str]], list[AccountMatch]] | None = (
    getattr(_module, "find_account_matches", None)
    if getattr(_module, _contract, None) == 1
    else None
)
_login_lookup_flag = "ZULIP_RUST_LOGIN_ACCOUNT_LOCATIONS"
_login_lookup_contract = "LOGIN_ACCOUNT_LOCATIONS_API"
_login_lookup_backend = (
    load_native_contract(_login_lookup_flag, _login_lookup_contract)
    if environ.get(_login_lookup_flag) == "1"
    else None
)
_find_login_locations: Callable[[CursorWrapper, str], list[tuple[int, int]]] | None = (
    getattr(_login_lookup_backend, "find_login_account_locations", None)
    if getattr(_login_lookup_backend, _login_lookup_contract, None) == 1
    else None
)
_signup_accounts_flag = "ZULIP_RUST_SIGNUP_ACCOUNT_LIST_READ"
_signup_accounts_contract = "SIGNUP_ACCOUNT_LIST_READ_API"
_signup_accounts_backend = (
    load_native_contract(_signup_accounts_flag, _signup_accounts_contract)
    if environ.get(_signup_accounts_flag) == "1"
    else None
)
_read_signup_accounts: (
    Callable[[CursorWrapper, str], list[tuple[int, int, str, str, str, str, int]] | None] | None
) = (
    getattr(_signup_accounts_backend, "read_signup_account_list", None)
    if getattr(_signup_accounts_backend, _signup_accounts_contract, None) == 1
    else None
)


def get_signup_account_rows(email: str) -> list[SignupAccountRow] | None:
    if (
        _read_signup_accounts is None
        or not is_exact_runtime_type(email, str)
        or router.routers
        or any(
            signal.has_listeners(model)
            for model in (Realm, UserProfile)
            for signal in (pre_init, post_init)
        )
    ):
        return None
    connection = connections[router.db_for_read(UserProfile)]
    if connection.vendor != "postgresql":
        return None
    with connection.cursor() as cursor:
        rows = _read_signup_accounts(cursor, email.strip())
    if rows is None:
        return None
    return [SignupAccountRow(*row) for row in rows]


def get_find_account_matches(emails: list[str]) -> list[AccountMatch]:
    if not emails:
        return []

    if _find_native is not None and not router.routers:
        connection = connections[router.db_for_read(UserProfile)]
        if connection.vendor == "postgresql":
            with connection.cursor() as cursor:
                return _find_native(cursor, emails)

    emails_q = Q()
    for email in emails:
        emails_q |= Q(delivery_email__iexact=email)
    return list(
        UserProfile.objects.filter(emails_q, is_active=True, is_bot=False, realm__deactivated=False)
        .order_by("id")
        .values_list("id", "delivery_email", "realm__name", "realm__string_id")
    )


def get_login_account_locations(email: str) -> list[LoginAccountMatch]:
    # Login hints include inactive accounts so the caller can pick its error message.
    matches = None
    if _find_login_locations is not None and not router.routers:
        connection = connections[router.db_for_read(UserProfile)]
        if connection.vendor == "postgresql":
            with connection.cursor() as cursor:
                matches = _find_login_locations(cursor, email)
    if matches is None:
        matches = list(
            UserProfile.objects.filter(delivery_email__iexact=email)
            .order_by("id")
            .values_list("realm_id", "id")
        )
    return [{"realm_id": realm_id, "id": user_id} for realm_id, user_id in matches]

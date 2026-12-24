from collections.abc import Callable
from os import environ
from typing import TypeAlias, TypedDict

from django.db import connections, router
from django.db.backends.utils import CursorWrapper
from django.db.models import Q

from zerver.lib.native_backend import load_native_contract
from zerver.models import UserProfile

AccountMatch: TypeAlias = tuple[int, str, str, str]


class LoginAccountMatch(TypedDict):
    realm_id: int
    id: int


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

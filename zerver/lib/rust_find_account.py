from collections.abc import Callable
from os import environ
from typing import TypeAlias

from django.db import connections, router
from django.db.backends.utils import CursorWrapper
from django.db.models import Q

from zerver.lib.native_backend import load_native_contract
from zerver.models import UserProfile

AccountMatch: TypeAlias = tuple[int, str, str, str]

_flag = "ZULIP_RUST_FIND_ACCOUNT_MATCHES"
_contract = "FIND_ACCOUNT_MATCHES_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_find_native: Callable[[CursorWrapper, list[str]], list[AccountMatch]] | None = (
    getattr(_module, "find_account_matches", None)
    if getattr(_module, _contract, None) == 1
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

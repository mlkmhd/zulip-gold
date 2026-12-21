from collections.abc import Callable
from os import environ

from django.db import DEFAULT_DB_ALIAS, DatabaseError, connections, router
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_save, pre_save
from django.utils.functional import SimpleLazyObject
from django.utils.timezone import now as timezone_now

from zerver.lib.native_backend import load_native_contract
from zerver.models import RealmAuditLog, UserProfile

_flag = "ZULIP_RUST_USER_TERMS_WRITE"
_contract = "USER_TERMS_WRITE_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_write_terms: Callable[[CursorWrapper, int, int, str | None], bool] | None = (
    getattr(_module, "write_user_terms_version", None)
    if getattr(_module, _contract, None) == 1
    else None
)
_write_audit: Callable[[CursorWrapper, dict[str, object]], None] | None = (
    getattr(_module, "write_user_terms_audit", None)
    if getattr(_module, _contract, None) == 1
    else None
)


def try_write_terms_version(user: UserProfile, old_version: str | None) -> bool:
    # Authentication and the assignment to tos_version have resolved Django's lazy wrappers.
    resolved: object = user
    while type(resolved) is SimpleLazyObject:
        resolved = resolved._wrapped
    if type(resolved) is not UserProfile:
        return False
    user = resolved
    if (
        _write_terms is None
        or _write_audit is None
        or user._state.adding
        or user._state.db != DEFAULT_DB_ALIAS
        or router.db_for_write(UserProfile, instance=user) != DEFAULT_DB_ALIAS
        or router.db_for_write(RealmAuditLog) != DEFAULT_DB_ALIAS
        or pre_save.has_listeners(UserProfile)
        or pre_save.has_listeners(RealmAuditLog)
        or post_save.has_listeners(RealmAuditLog)
    ):
        return False
    connection = connections[DEFAULT_DB_ALIAS]
    if connection.vendor != "postgresql" or not connection.in_atomic_block:
        return False
    with connection.cursor() as cursor:
        if not _write_terms(cursor, user.id, user.realm_id, user.tos_version):
            raise DatabaseError("Save with update_fields did not affect any rows.")
    post_save.send(
        sender=UserProfile,
        instance=user,
        created=False,
        raw=False,
        using=DEFAULT_DB_ALIAS,
        update_fields=frozenset({"tos_version"}),
    )
    with connection.cursor() as cursor:
        _write_audit(
            cursor,
            {
                "realm": user.realm_id,
                "target": user.id,
                "old_version": old_version,
                "new_version": user.tos_version,
                "event_time": timezone_now(),
            },
        )
    return True

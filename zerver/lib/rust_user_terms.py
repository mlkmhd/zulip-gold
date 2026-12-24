import json
from collections.abc import Callable
from datetime import datetime
from os import environ
from typing import Literal

from django.db import DEFAULT_DB_ALIAS, DatabaseError, connections, router
from django.db.backends.base.base import BaseDatabaseWrapper
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_init, post_save, pre_init, pre_save
from django.utils.functional import SimpleLazyObject
from django.utils.timezone import now as timezone_now

from zerver.lib.native_backend import load_native_contract
from zerver.models import RealmAuditLog, UserProfile
from zerver.models.realm_audit_logs import AuditLogEventType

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
_first_login_flag = "ZULIP_RUST_FIRST_LOGIN_PROFILE_WRITE"
_first_login_contract = "FIRST_LOGIN_PROFILE_WRITE_API"
_first_login_module = (
    load_native_contract(_first_login_flag, _first_login_contract)
    if environ.get(_first_login_flag) == "1"
    else None
)
FirstLoginField = Literal["is_imported_stub", "date_joined"]
_write_first_login_field: (
    Callable[[CursorWrapper, int, FirstLoginField, bool | datetime], bool] | None
) = (
    getattr(_first_login_module, "write_first_login_field", None)
    if getattr(_first_login_module, _first_login_contract, None) == 1
    else None
)
_write_first_login_audit: Callable[[CursorWrapper, dict[str, object]], None] | None = (
    getattr(_first_login_module, "write_first_login_audit", None)
    if getattr(_first_login_module, _first_login_contract, None) == 1
    else None
)


def _profile_write_context(user: UserProfile) -> tuple[UserProfile, BaseDatabaseWrapper] | None:
    # Authentication and the field assignment have resolved Django's lazy wrappers.
    resolved: object = user
    while type(resolved) is SimpleLazyObject:
        resolved = resolved._wrapped
    if type(resolved) is not UserProfile:
        return None
    user = resolved
    if (
        user._state.adding
        or user._state.db != DEFAULT_DB_ALIAS
        or router.db_for_write(UserProfile, instance=user) != DEFAULT_DB_ALIAS
        or router.db_for_write(RealmAuditLog) != DEFAULT_DB_ALIAS
        or pre_save.has_listeners(UserProfile)
        or pre_save.has_listeners(RealmAuditLog)
        or post_save.has_listeners(RealmAuditLog)
    ):
        return None
    connection = connections[DEFAULT_DB_ALIAS]
    if connection.vendor != "postgresql" or not connection.in_atomic_block:
        return None
    return user, connection


def _send_profile_post_save(user: UserProfile, field: str) -> None:
    post_save.send(
        sender=UserProfile,
        instance=user,
        created=False,
        raw=False,
        using=DEFAULT_DB_ALIAS,
        update_fields=frozenset({field}),
    )


def try_write_terms_version(user: UserProfile, old_version: str | None) -> bool:
    if _write_terms is None or _write_audit is None:
        return False
    context = _profile_write_context(user)
    if context is None:
        return False
    user, connection = context
    with connection.cursor() as cursor:
        if not _write_terms(cursor, user.id, user.realm_id, user.tos_version):
            raise DatabaseError("Save with update_fields did not affect any rows.")
    _send_profile_post_save(user, "tos_version")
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


def try_write_first_login_profile(
    user: UserProfile,
    field: FirstLoginField,
    event_type: AuditLogEventType,
    extra_data: dict[str, str] | None = None,
) -> bool:
    if (
        _write_first_login_field is None
        or _write_first_login_audit is None
        or router.routers
        or pre_init.has_listeners(RealmAuditLog)
        or post_init.has_listeners(RealmAuditLog)
    ):
        return False
    context = _profile_write_context(user)
    if context is None:
        return False
    user, connection = context
    value = user.date_joined if field == "date_joined" else user.is_imported_stub
    with connection.cursor() as cursor:
        if not _write_first_login_field(cursor, user.id, field, value):
            raise DatabaseError("Save with update_fields did not affect any rows.")
    _send_profile_post_save(user, field)
    with connection.cursor() as cursor:
        _write_first_login_audit(
            cursor,
            {
                "realm": user.realm.id,
                "target": user.id,
                "event_type": event_type,
                "event_time": timezone_now(),
                "extra_data": json.dumps(extra_data or {}),
            },
        )
    return True

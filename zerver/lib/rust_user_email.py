from collections.abc import Callable
from datetime import datetime
from os import environ

from django.db import DatabaseError, connections, router
from django.db.backends.base.base import BaseDatabaseWrapper
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_save, pre_save

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import RealmAuditLog, UserProfile

_flag = "ZULIP_RUST_USER_EMAIL_WRITE"
_contract = "USER_EMAIL_WRITE_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_write_email: Callable[[CursorWrapper, int, int, str, bool], bool] | None = (
    getattr(_module, "write_user_delivery_email", None)
    if getattr(_module, _contract, None) == 1
    else None
)
_write_audit: Callable[[CursorWrapper, dict[str, object]], None] | None = (
    getattr(_module, "write_user_delivery_email_audit", None)
    if getattr(_module, _contract, None) == 1
    else None
)


def _connection(user: UserProfile, database: str) -> BaseDatabaseWrapper | None:
    if (
        not is_exact_runtime_type(user, UserProfile)
        or user._state.adding
        or user._state.db != database
    ):
        return None
    connection = connections[database]
    if connection.vendor != "postgresql" or not connection.in_atomic_block:
        return None
    return connection


def try_write_delivery_email(user: UserProfile, public_email: bool) -> bool:
    if _write_email is None or pre_save.has_listeners(UserProfile):
        return False
    database = router.db_for_write(UserProfile, instance=user)
    connection = _connection(user, database)
    if connection is None or (public_email and user.email != user.delivery_email):
        return False
    with connection.cursor() as cursor:
        if not _write_email(cursor, user.id, user.realm_id, user.delivery_email, public_email):
            raise DatabaseError("Save with update_fields did not affect any rows.")
    update_fields = {"delivery_email"}
    if public_email:
        update_fields.add("email")
    post_save.send(
        sender=UserProfile,
        instance=user,
        created=False,
        raw=False,
        using=database,
        update_fields=frozenset(update_fields),
    )
    return True


def try_write_email_change_audit(
    user: UserProfile,
    actor: UserProfile | None,
    old_email: str,
    new_email: str,
    event_time: datetime,
) -> bool:
    if (
        _write_audit is None
        or (actor is not None and not is_exact_runtime_type(actor, UserProfile))
        or pre_save.has_listeners(RealmAuditLog)
        or post_save.has_listeners(RealmAuditLog)
    ):
        return False
    database = router.db_for_write(RealmAuditLog)
    connection = _connection(user, database)
    if connection is None or (actor is not None and actor._state.db != database):
        return False
    with connection.cursor() as cursor:
        _write_audit(
            cursor,
            {
                "realm": user.realm_id,
                "target": user.id,
                "actor": None if actor is None else actor.id,
                "old_email": old_email,
                "new_email": new_email,
                "event_time": event_time,
            },
        )
    return True

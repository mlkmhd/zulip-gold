from collections.abc import Callable
from datetime import datetime
from os import environ

import orjson
from django.db import connections, router
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_save, pre_save

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.lib.user_counts import realm_user_count_by_role
from zerver.models import RealmAuditLog, UserProfile
from zerver.models.groups import NamedUserGroup, UserGroupMembership

_flag = "ZULIP_RUST_ACCOUNT_CREATION_WRITE"
_contract = "ACCOUNT_CREATION_WRITE_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_write_memberships: Callable[[CursorWrapper, int, list[int]], None] | None = (
    getattr(_module, "insert_account_creation_memberships", None)
    if getattr(_module, _contract, None) == 1
    else None
)
_write_audit: Callable[[CursorWrapper, int, int, int, datetime, str, list[int]], None] | None = (
    getattr(_module, "insert_account_creation_audit", None)
    if getattr(_module, _contract, None) == 1
    else None
)


def try_write_account_creation(
    user: UserProfile, actor: UserProfile, groups: list[NamedUserGroup]
) -> bool:
    if (
        _write_memberships is None
        or _write_audit is None
        or not is_exact_runtime_type(user, UserProfile)
        or not is_exact_runtime_type(actor, UserProfile)
    ):
        return False
    database = router.db_for_write(UserGroupMembership)
    if (
        database != router.db_for_write(RealmAuditLog)
        or user._state.db != database
        or actor._state.db != database
        or any(group._state.db != database or not group.is_system_group for group in groups)
        or any(
            signal.has_listeners(model)
            for signal in (pre_save, post_save)
            for model in (UserGroupMembership, RealmAuditLog)
        )
    ):
        return False
    connection = connections[database]
    if connection.vendor != "postgresql" or not connection.in_atomic_block:
        return False

    group_ids = [group.id for group in groups]
    with connection.cursor() as cursor:
        _write_memberships(cursor, user.id, group_ids)
        counts = {RealmAuditLog.ROLE_COUNT: realm_user_count_by_role(user.realm)}
        _write_audit(
            cursor,
            user.realm_id,
            actor.id,
            user.id,
            user.date_joined,
            orjson.dumps(counts).decode("utf-8"),
            group_ids,
        )
    return True

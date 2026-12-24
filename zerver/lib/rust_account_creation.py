from collections.abc import Callable
from datetime import datetime
from os import environ

import orjson
from django.db import connections, router
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_init, post_save, pre_init, pre_save
from django.utils.timezone import now as timezone_now

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.lib.user_counts import realm_user_count_by_role
from zerver.models import Realm, RealmAuditLog, UserProfile
from zerver.models.groups import NamedUserGroup, UserGroupMembership
from zerver.models.realm_audit_logs import AuditLogEventType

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
_write_signup_group_audit: (
    Callable[[CursorWrapper, int, int | None, int, datetime, int, list[int]], None] | None
) = (
    getattr(_module, "insert_signup_group_membership_audit", None)
    if getattr(_module, "SIGNUP_GROUP_MEMBERSHIP_WRITE_API", None) == 1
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


def try_write_signup_group_memberships(
    user: UserProfile, realm: Realm, actor: UserProfile | None, groups: list[NamedUserGroup]
) -> datetime | None:
    if (
        _write_memberships is None
        or _write_signup_group_audit is None
        or not groups
        or router.routers
        or not is_exact_runtime_type(user, UserProfile)
        or user.realm_id != realm.id
    ):
        return None
    database = router.db_for_write(UserGroupMembership)
    connection = connections[database]
    if (
        connection.vendor != "postgresql"
        or not connection.in_atomic_block
        or database != router.db_for_write(RealmAuditLog)
        or user._state.db != database
        or realm._state.db != database
        or (actor is not None and (actor._state.db != database or actor._state.adding))
        or any(
            not is_exact_runtime_type(group, NamedUserGroup)
            or group._state.db != database
            or group._state.adding
            or group.realm_id != realm.id
            or group.realm_for_sharding_id != realm.id
            or group.is_system_group
            for group in groups
        )
        or any(
            signal.has_listeners(model)
            for signal in (pre_init, post_init)
            for model in (UserGroupMembership, RealmAuditLog)
        )
    ):
        return None

    group_ids = [group.id for group in groups]
    with connection.cursor() as cursor:
        _write_memberships(cursor, user.id, group_ids)
        event_time = timezone_now()
        _write_signup_group_audit(
            cursor,
            realm.id,
            actor.id if actor is not None else None,
            user.id,
            event_time,
            AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_ADDED,
            group_ids,
        )
    return event_time

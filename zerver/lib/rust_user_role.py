from collections.abc import Callable
from datetime import datetime
from os import environ

from django.db import connections, router
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_save, pre_save

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import NamedUserGroup, RealmAuditLog, UserGroupMembership, UserProfile

_flag = "ZULIP_RUST_ROLE_MEMBERSHIP_WRITE"
_contract = "ROLE_MEMBERSHIP_WRITE_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_write_membership: (
    Callable[[CursorWrapper, int, int, int | None, int, int, datetime], None] | None
) = (
    getattr(_module, "write_role_membership", None)
    if getattr(_module, _contract, None) == 1
    else None
)


def try_write_role_membership(
    user: UserProfile,
    actor: UserProfile | None,
    old_group: NamedUserGroup,
    new_group: NamedUserGroup,
    event_time: datetime,
) -> bool:
    if (
        _write_membership is None
        or not is_exact_runtime_type(user, UserProfile)
        or (actor is not None and not is_exact_runtime_type(actor, UserProfile))
        or pre_save.has_listeners(UserGroupMembership)
        or post_save.has_listeners(UserGroupMembership)
    ):
        return False
    database = router.db_for_write(UserGroupMembership)
    if (
        router.db_for_write(RealmAuditLog) != database
        or user._state.db != database
        or (actor is not None and actor._state.db != database)
        or any(
            not is_exact_runtime_type(group, NamedUserGroup)
            or group._state.db != database
            or not group.is_system_group
            or group.realm_for_sharding_id != user.realm_id
            for group in (old_group, new_group)
        )
    ):
        return False
    connection = connections[database]
    if connection.vendor != "postgresql" or not connection.in_atomic_block:
        return False
    with connection.cursor() as cursor:
        _write_membership(
            cursor,
            user.realm_id,
            user.id,
            None if actor is None else actor.id,
            old_group.id,
            new_group.id,
            event_time,
        )
    return True

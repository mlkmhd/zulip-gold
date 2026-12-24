from collections.abc import Callable
from datetime import datetime
from os import environ

from django.db import connections, router
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_init, pre_init
from django.utils.timezone import now as timezone_now

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.lib.stream_subscription import SubInfo
from zerver.models import Realm, RealmAuditLog, Stream, Subscription, UserProfile
from zerver.models.realm_audit_logs import AuditLogEventType

_flag = "ZULIP_RUST_SIGNUP_SUBSCRIPTION_WRITE"
_contract = "SIGNUP_SUBSCRIPTION_WRITE_API"
_backend = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_SubscriptionRow = tuple[int, str, bool | None]
_insert: Callable[[CursorWrapper, int, bool, list[_SubscriptionRow]], dict[int, int]] | None = (
    getattr(_backend, "insert_signup_subscriptions", None)
    if getattr(_backend, _contract, None) == 1
    else None
)
_audit: Callable[[CursorWrapper, int, int | None, int, datetime, int, list[int]], None] | None = (
    getattr(_backend, "insert_signup_subscription_audit", None)
    if getattr(_backend, _contract, None) == 1
    else None
)


def try_write_signup_subscriptions(
    realm: Realm, actor: UserProfile | None, subscriptions: list[SubInfo]
) -> bool:
    if _insert is None or _audit is None or not subscriptions or router.routers:
        return False
    user = subscriptions[0].user
    database = router.db_for_write(Subscription)
    connection = connections[database]
    if (
        connection.vendor != "postgresql"
        or not connection.in_atomic_block
        or database != router.db_for_write(RealmAuditLog)
        or pre_init.has_listeners(RealmAuditLog)
        or post_init.has_listeners(RealmAuditLog)
        or realm._state.db != database
        or not is_exact_runtime_type(user, UserProfile)
        or user._state.db != database
        or user.realm_id != realm.id
        or (actor is not None and (actor._state.db != database or actor._state.adding))
    ):
        return False

    rows = []
    for info in subscriptions:
        sub = info.sub
        if (
            not is_exact_runtime_type(sub, Subscription)
            or not is_exact_runtime_type(info.stream, Stream)
            or info.stream._state.db != database
            or info.stream.realm_id != realm.id
            or info.stream.recipient_id != sub.recipient_id
            or info.user is not user
            or sub.user_profile_id != user.id
            or sub._state.db != database
            or not sub._state.adding
            or getattr(sub, "pk", None) is not None
            or not sub.active
            or sub.is_user_active != user.is_active
            or sub.is_muted
            or sub.pin_to_top
            or sub.audible_notifications is not None
            or sub.desktop_notifications is not None
            or sub.email_notifications is not None
            or sub.wildcard_mentions_notify is not None
        ):
            return False
        rows.append((sub.recipient_id, sub.color, sub.push_notifications))

    with connection.cursor() as cursor:
        ids = _insert(cursor, user.id, user.is_active, rows)
        for info in subscriptions:
            info.sub.id = ids[info.sub.recipient_id]
            info.sub._state.adding = False
        _audit(
            cursor,
            realm.id,
            actor.id if actor is not None else None,
            user.id,
            timezone_now(),
            AuditLogEventType.SUBSCRIPTION_CREATED,
            [info.stream.id for info in subscriptions],
        )
    return True

from collections.abc import Callable
from datetime import datetime
from os import environ

from django.db import connections, router, transaction
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_init, post_save, pre_init, pre_save
from django.utils.timezone import now as timezone_now

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import Realm, UserProfile
from zerver.models.users import ExternalAuthID

_flag = "ZULIP_RUST_EXTERNAL_AUTH_ID_WRITE"
_contract = "EXTERNAL_AUTH_ID_WRITE_API"
_backend = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_insert: Callable[[CursorWrapper, int, int, list[str], list[str], list[datetime]], None] | None = (
    getattr(_backend, "insert_external_auth_ids", None)
    if getattr(_backend, _contract, None) == 1
    else None
)


def try_insert_external_auth_ids(
    user: UserProfile, realm: Realm, external_ids: dict[str, str]
) -> bool:
    if (
        _insert is None
        or not is_exact_runtime_type(user, UserProfile)
        or not is_exact_runtime_type(realm, Realm)
        or not is_exact_runtime_type(external_ids, dict)
        or not external_ids
        or user.realm_id != realm.id
        or router.routers
        or any(
            signal.has_listeners(ExternalAuthID)
            for signal in (pre_init, post_init, pre_save, post_save)
        )
        or any(
            not is_exact_runtime_type(method, str) or not is_exact_runtime_type(external_id, str)
            for method, external_id in external_ids.items()
        )
    ):
        return False
    database = router.db_for_write(ExternalAuthID)
    connection = connections[database]
    if (
        connection.vendor != "postgresql"
        or user._state.db != database
        or user._state.adding
        or realm._state.db != database
        or realm._state.adding
        or (len(external_ids) > 1 and not connection.in_atomic_block)
    ):
        return False

    with (
        transaction.mark_for_rollback_on_error(using=database),
        connection.cursor() as cursor,
    ):
        _insert(
            cursor,
            user.id,
            realm.id,
            list(external_ids),
            list(external_ids.values()),
            [timezone_now() for _ in external_ids],
        )
    return True

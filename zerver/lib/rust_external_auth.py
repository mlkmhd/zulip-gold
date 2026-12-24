from collections.abc import Callable
from datetime import datetime
from logging import Logger
from os import environ

from django.db import DatabaseError, IntegrityError, connections, router, transaction
from django.db.backends.base.base import BaseDatabaseWrapper
from django.db.backends.utils import CursorWrapper
from django.db.models import Model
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
_ldap_sync_contract = "LDAP_EXTERNAL_AUTH_ID_SYNC_API"
_read_for_ldap_sync: Callable[[CursorWrapper, int, str], list[tuple[int, str]]] | None = (
    getattr(_backend, "read_external_auth_id_for_user", None)
    if getattr(_backend, _ldap_sync_contract, None) == 1
    else None
)
_update_for_ldap_sync: Callable[[CursorWrapper, int, str], bool] | None = (
    getattr(_backend, "update_ldap_external_auth_id", None)
    if getattr(_backend, _ldap_sync_contract, None) == 1
    else None
)
_read_flag = "ZULIP_RUST_EXTERNAL_AUTH_ID_READ"
_read_contract = "EXTERNAL_AUTH_ID_READ_API"
_read_backend = (
    load_native_contract(_read_flag, _read_contract) if environ.get(_read_flag) == "1" else None
)
_read: Callable[[CursorWrapper, int, str, str], list[tuple[str | None]]] | None = (
    getattr(_read_backend, "read_external_auth_linked_email", None)
    if getattr(_read_backend, _read_contract, None) == 1
    else None
)
_read_for_user: Callable[[CursorWrapper, int, str], list[tuple[int, str]]] | None = (
    getattr(_read_backend, "read_external_auth_id_for_user", None)
    if getattr(_read_backend, "EXTERNAL_AUTH_ID_USER_READ_API", None) == 1
    else None
)


def _read_connection(
    record: Realm | UserProfile, *models: type[Model]
) -> BaseDatabaseWrapper | None:
    if (
        record._state.adding
        or router.routers
        or any(signal.has_listeners(model) for signal in (pre_init, post_init) for model in models)
    ):
        return None
    database = router.db_for_read(ExternalAuthID)
    connection = connections[database]
    if connection.vendor != "postgresql" or record._state.db != database:
        return None
    return connection


def get_external_auth_linked_email(realm: Realm, method: str, external_id: str) -> str:
    if (
        _read is not None
        and is_exact_runtime_type(realm, Realm)
        and is_exact_runtime_type(method, str)
        and is_exact_runtime_type(external_id, str)
    ):
        connection = _read_connection(realm, ExternalAuthID, UserProfile)
        if connection is not None:
            with connection.cursor() as cursor:
                rows = _read(cursor, realm.id, method, external_id)
            if not rows:
                raise ExternalAuthID.DoesNotExist("ExternalAuthID matching query does not exist.")
            if len(rows) == 1:
                (linked_email,) = rows[0]
                if linked_email is not None:
                    return linked_email

    return ExternalAuthID.objects.get(
        realm=realm, external_auth_method_name=method, external_auth_id=external_id
    ).user.delivery_email


def find_account_external_auth_id(
    user: UserProfile, method: str, *, first: bool = False
) -> tuple[int, str] | None:
    if (
        _read_for_user is not None
        and is_exact_runtime_type(user, UserProfile)
        and is_exact_runtime_type(method, str)
    ):
        connection = _read_connection(user, ExternalAuthID)
        if connection is not None:
            with connection.cursor() as cursor:
                rows = _read_for_user(cursor, user.id, method)
            if not rows:
                return None
            if first or len(rows) == 1:
                return rows[0]

    queryset = ExternalAuthID.objects.filter(user=user, external_auth_method_name=method)
    if first:
        link = queryset.first()
        if link is None:
            return None
    else:
        try:
            link = queryset.get()
        except ExternalAuthID.DoesNotExist:
            return None
    return link.id, link.external_auth_id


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


def _log_ldap_identity_change(user_id: int, old_id: str, new_id: str, logger: Logger) -> None:
    logger.warning(
        "User %s had mismatched ExternalAuthID record. Updating %s => %s",
        user_id,
        old_id,
        new_id,
    )


def _try_sync_ldap_external_auth_id(
    user: UserProfile, method: str, external_id: str, logger: Logger
) -> bool:
    if (
        _insert is None
        or _read_for_ldap_sync is None
        or _update_for_ldap_sync is None
        or not is_exact_runtime_type(user, UserProfile)
        or not is_exact_runtime_type(method, str)
        or not is_exact_runtime_type(external_id, str)
        or router.routers
        or any(
            signal.has_listeners(ExternalAuthID)
            for signal in (pre_init, post_init, pre_save, post_save)
        )
    ):
        return False
    database = router.db_for_write(ExternalAuthID)
    connection = connections[database]
    if connection.vendor != "postgresql" or user._state.db != database or user._state.adding:
        return False
    realm = user.realm
    if realm._state.db != database or realm._state.adding:
        return False

    with connection.cursor() as cursor:
        rows = _read_for_ldap_sync(cursor, user.id, method)
        if not rows:
            try:
                with transaction.atomic(using=database):
                    _insert(cursor, user.id, realm.id, [method], [external_id], [timezone_now()])
            except IntegrityError:
                # Match get_or_create's retry on the write database. A uniqueness
                # conflict with a different user can still leave this lookup empty.
                rows = _read_for_ldap_sync(cursor, user.id, method)
                if not rows:
                    raise
            else:
                return True

        if len(rows) != 1:
            return False
        row_id, previous_id = rows[0]
        if previous_id != external_id:
            _log_ldap_identity_change(user.id, previous_id, external_id, logger)
            with transaction.mark_for_rollback_on_error(using=database):
                if not _update_for_ldap_sync(cursor, row_id, external_id):
                    raise DatabaseError("Save with update_fields did not affect any rows.")
    return True


def sync_ldap_external_auth_id(
    user: UserProfile, method: str, external_id: str, logger: Logger
) -> None:
    if _try_sync_ldap_external_auth_id(user, method, external_id, logger):
        return

    link, created = ExternalAuthID.objects.get_or_create(
        external_auth_method_name=method,
        user=user,
        defaults={"external_auth_id": external_id, "realm": user.realm},
    )
    if created or link.external_auth_id == external_id:
        return

    _log_ldap_identity_change(user.id, link.external_auth_id, external_id, logger)
    link.external_auth_id = external_id
    link.save(update_fields=["external_auth_id"])

from collections.abc import Callable
from os import environ
from typing import TypeVar

from django.contrib.contenttypes.models import ContentType
from django.db import connections, router, transaction
from django.db.backends.base.base import BaseDatabaseWrapper
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_init, post_save, pre_init, pre_save
from django.utils.timezone import now as timezone_now

from confirmation import settings as confirmation_settings
from confirmation.models import (
    Confirmation,
    check_confirmation_status,
    confirmation_url,
    default_confirmation_expiry_date,
    generate_key,
    get_object_from_key,
    load_confirmation_reader,
    try_read_native_confirmation,
)
from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import (
    MultiuseInvite,
    PreregistrationRealm,
    PreregistrationUser,
    Realm,
    RealmAuditLog,
    UserProfile,
)
from zerver.models.prereg_users import RealmCreationStatus
from zerver.models.realm_audit_logs import AuditLogEventType

_flag = "ZULIP_RUST_SIGNUP_CONFIRMATION_WRITE"
_contract = "SIGNUP_CONFIRMATION_WRITE_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_write_native: Callable[[CursorWrapper, dict[str, object]], None] | None = (
    getattr(_module, "write_signup_confirmation", None)
    if getattr(_module, _contract, None) == 2
    else None
)
_consume_native: Callable[[CursorWrapper, dict[str, object]], bool] | None = (
    getattr(_module, "consume_signup_confirmation", None)
    if getattr(_module, "SIGNUP_CONFIRMATION_CONSUMPTION_API", None) == 1
    else None
)
_write_realm_native: Callable[[CursorWrapper, dict[str, object]], None] | None = (
    getattr(_module, "write_realm_signup_confirmation", None)
    if getattr(_module, "REALM_SIGNUP_CONFIRMATION_WRITE_API", None) == 1
    else None
)
_realm_completion_contract = "REALM_SIGNUP_COMPLETION_WRITE_API"
_link_realm_native: Callable[[CursorWrapper, int, int, int | None], bool] | None = (
    getattr(_module, "link_realm_signup_record", None)
    if getattr(_module, _realm_completion_contract, None) == 1
    else None
)
_attribute_realm_native: Callable[[CursorWrapper, int, int, int], bool] | None = (
    getattr(_module, "attribute_realm_signup_audit", None)
    if getattr(_module, _realm_completion_contract, None) == 1
    else None
)
_read_native = load_confirmation_reader("ZULIP_RUST_SIGNUP_CONFIRMATION_READ")


ConfirmationModel = TypeVar(
    "ConfirmationModel",
    bound=PreregistrationUser | PreregistrationRealm | MultiuseInvite | RealmCreationStatus,
)


def _try_read_confirmation(
    key: str, models: dict[int, type[ConfirmationModel]]
) -> tuple[ConfirmationModel, int] | None:
    lookup = try_read_native_confirmation(_read_native, key, models)
    if lookup is not None:
        check_confirmation_status(lookup[0])
    return lookup


def get_signup_preregistration_from_key(
    key: str,
) -> tuple[PreregistrationUser | PreregistrationRealm, bool]:
    models: dict[int, type[PreregistrationUser | PreregistrationRealm]] = {
        Confirmation.USER_REGISTRATION: PreregistrationUser,
        Confirmation.INVITATION: PreregistrationUser,
        Confirmation.NEW_REALM_USER_REGISTRATION: PreregistrationRealm,
    }
    lookup = _try_read_confirmation(key, models)
    if lookup is not None:
        preregistration, confirmation_type = lookup
    else:
        obj = get_object_from_key(key, list(models), mark_object_used=False)
        assert isinstance(obj, PreregistrationRealm | PreregistrationUser)
        preregistration = obj
        confirmation_type = preregistration.confirmation.get().type
    return preregistration, confirmation_type == Confirmation.NEW_REALM_USER_REGISTRATION


def get_multiuse_invite_from_key(key: str) -> MultiuseInvite:
    return _get_signup_confirmation(key, Confirmation.MULTIUSE_INVITE, MultiuseInvite)


def get_realm_creation_from_key(key: str) -> RealmCreationStatus:
    return _get_signup_confirmation(key, Confirmation.CAN_CREATE_REALM, RealmCreationStatus)


def _get_signup_confirmation(
    key: str, confirmation_type: int, model: type[ConfirmationModel]
) -> ConfirmationModel:
    lookup = _try_read_confirmation(key, {confirmation_type: model})
    if lookup is not None:
        return lookup[0]
    confirmation = get_object_from_key(key, [confirmation_type], mark_object_used=False)
    assert isinstance(confirmation, model)
    return confirmation


def try_create_signup_confirmation(
    email: str, realm: Realm, invite: MultiuseInvite | None = None
) -> str | None:
    if _write_native is None or not is_exact_runtime_type(email, str):
        return None
    database = router.db_for_write(PreregistrationUser)
    if database != router.db_for_write(Confirmation) or realm._state.db != database:
        return None
    connection = connections[database]
    if connection.vendor != "postgresql":
        return None
    if invite is not None and (
        not is_exact_runtime_type(invite, MultiuseInvite)
        or invite.realm_id != realm.id
        or invite._state.db != database
        or invite.status != 0
    ):
        return None

    invited_at = timezone_now()
    key = generate_key()
    date_sent = timezone_now()
    confirmation_type = Confirmation.USER_REGISTRATION
    content_type = ContentType.objects.db_manager(database).get_for_model(PreregistrationUser)
    with connection.cursor() as cursor:
        _write_native(
            cursor,
            {
                "email": email,
                "realm": realm.id,
                "role": PreregistrationUser.INVITE_AS["MEMBER"]
                if invite is None
                else invite.invited_as,
                "include_defaults": invite is None or invite.include_realm_default_subscriptions,
                "invite": None if invite is None else invite.id,
                "welcome_text": None if invite is None else invite.welcome_message_custom_text,
                "invited_at": invited_at,
                "key": key,
                "content_type": content_type.id,
                "date_sent": date_sent,
                "confirmation_type": confirmation_type,
                "expiry_date": default_confirmation_expiry_date(confirmation_type, date_sent),
            },
        )
    return confirmation_url(key, realm, confirmation_type)


def try_create_realm_signup_confirmation(
    email: str,
    name: str,
    subdomain: str,
    org_type: int,
    language: str,
    import_from: str,
) -> str | None:
    if _write_realm_native is None:
        return None
    database = router.db_for_write(PreregistrationRealm)
    if database != router.db_for_write(Confirmation):
        return None
    connection = connections[database]
    if connection.vendor != "postgresql":
        return None

    key = generate_key()
    date_sent = timezone_now()
    confirmation_type = Confirmation.NEW_REALM_USER_REGISTRATION
    content_type = ContentType.objects.db_manager(database).get_for_model(PreregistrationRealm)
    with connection.cursor() as cursor:
        _write_realm_native(
            cursor,
            {
                "email": email,
                "name": name,
                "subdomain": subdomain,
                "org_type": org_type,
                "language": language,
                "import_from": import_from,
                "key": key,
                "content_type": content_type.id,
                "date_sent": date_sent,
                "confirmation_type": confirmation_type,
                "expiry_date": default_confirmation_expiry_date(confirmation_type, date_sent),
            },
        )
    return confirmation_url(key, None, confirmation_type)


def try_consume_signup_confirmation(
    user: UserProfile, preregistration: PreregistrationUser
) -> bool:
    if (
        _consume_native is None
        or not is_exact_runtime_type(user, UserProfile)
        or not is_exact_runtime_type(preregistration, PreregistrationUser)
        or preregistration.realm_id != user.realm_id
    ):
        return False
    database = router.db_for_write(PreregistrationUser, instance=preregistration)
    if user._state.db != database or preregistration._state.db != database:
        return False
    connection = connections[database]
    if connection.vendor != "postgresql":
        return False

    with connection.cursor() as cursor:
        consumed = _consume_native(
            cursor,
            {
                "preregistration": preregistration.id,
                "realm": user.realm_id,
                "user": user.id,
                "email": user.delivery_email,
                "used": confirmation_settings.STATUS_USED,
                "revoked": confirmation_settings.STATUS_REVOKED,
            },
        )
    if consumed:
        preregistration.status = confirmation_settings.STATUS_USED
        preregistration.created_user = user
    return consumed


def _realm_signup_connection(
    model: type[PreregistrationRealm] | type[RealmAuditLog],
    *records: Realm | UserProfile | PreregistrationRealm,
) -> BaseDatabaseWrapper | None:
    if router.routers or pre_save.has_listeners(model) or post_save.has_listeners(model):
        return None
    database = router.db_for_write(model)
    connection = connections[database]
    if connection.vendor != "postgresql" or any(
        record._state.db != database or record._state.adding for record in records
    ):
        return None
    return connection


def try_link_signup_realm(preregistration: PreregistrationRealm, realm: Realm) -> bool:
    if (
        _link_realm_native is None
        or not is_exact_runtime_type(preregistration, PreregistrationRealm)
        or not is_exact_runtime_type(realm, Realm)
    ):
        return False
    connection = _realm_signup_connection(PreregistrationRealm, preregistration, realm)
    if connection is None:
        return False
    with (
        transaction.mark_for_rollback_on_error(using=connection.alias),
        connection.cursor() as cursor,
    ):
        return _link_realm_native(cursor, preregistration.id, realm.id, preregistration.status)


def try_link_signup_realm_owner(preregistration: PreregistrationRealm, owner: UserProfile) -> bool:
    if (
        _link_realm_native is None
        or not is_exact_runtime_type(preregistration, PreregistrationRealm)
        or not is_exact_runtime_type(owner, UserProfile)
        or preregistration.created_realm_id != owner.realm_id
    ):
        return False
    connection = _realm_signup_connection(PreregistrationRealm, preregistration, owner)
    if connection is None:
        return False
    with (
        transaction.mark_for_rollback_on_error(using=connection.alias),
        connection.cursor() as cursor,
    ):
        return _link_realm_native(cursor, preregistration.id, owner.id, None)


def try_attribute_signup_realm_creation(realm: Realm, owner: UserProfile) -> bool:
    if (
        _attribute_realm_native is None
        or not is_exact_runtime_type(realm, Realm)
        or not is_exact_runtime_type(owner, UserProfile)
        or realm.id != owner.realm_id
        or pre_init.has_listeners(RealmAuditLog)
        or post_init.has_listeners(RealmAuditLog)
    ):
        return False
    connection = _realm_signup_connection(RealmAuditLog, realm, owner)
    if connection is None or not connection.in_atomic_block:
        return False
    with (
        transaction.mark_for_rollback_on_error(using=connection.alias),
        connection.cursor() as cursor,
    ):
        return _attribute_realm_native(cursor, realm.id, owner.id, AuditLogEventType.REALM_CREATED)

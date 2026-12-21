from collections.abc import Callable
from datetime import datetime
from os import environ

from django.contrib.contenttypes.models import ContentType
from django.db import connections, router
from django.db.backends.utils import CursorWrapper
from django.utils.timezone import now as timezone_now

from confirmation import settings as confirmation_settings
from confirmation.models import (
    Confirmation,
    ConfirmationKeyError,
    confirmation_url,
    default_confirmation_expiry_date,
    generate_key,
)
from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import (
    MultiuseInvite,
    PreregistrationRealm,
    PreregistrationUser,
    Realm,
    UserProfile,
)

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
_read_flag = "ZULIP_RUST_SIGNUP_CONFIRMATION_READ"
_read_contract = "SIGNUP_CONFIRMATION_READ_API"
_read_module = (
    load_native_contract(_read_flag, _read_contract) if environ.get(_read_flag) == "1" else None
)
_read_native: (
    Callable[[CursorWrapper, str, list[int]], tuple[int, int, datetime | None, str] | None] | None
) = (
    getattr(_read_module, "read_signup_confirmation", None)
    if getattr(_read_module, _read_contract, None) == 1
    else None
)


def try_read_signup_confirmation(
    key: str, confirmation_types: list[int]
) -> tuple[PreregistrationUser | PreregistrationRealm, bool] | None:
    if (
        _read_native is None
        or not is_exact_runtime_type(key, str)
        or len(key) not in (24, 40)
        or not key.isascii()
        or not key.isalnum()
    ):
        return None
    database = router.db_for_read(Confirmation)
    if any(
        router.db_for_read(model) != database
        for model in (PreregistrationRealm, PreregistrationUser)
    ):
        return None
    connection = connections[database]
    if connection.vendor != "postgresql":
        return None
    with connection.cursor() as cursor:
        lookup = _read_native(cursor, key, confirmation_types)
    if lookup is None:
        return None
    preregistration_id, confirmation_type, expiry_date, object_type = lookup
    realm_creation = confirmation_type == Confirmation.NEW_REALM_USER_REGISTRATION
    model = PreregistrationRealm if realm_creation else PreregistrationUser
    if object_type != model._meta.model_name:
        return None
    if expiry_date is not None and timezone_now() > expiry_date:
        raise ConfirmationKeyError(ConfirmationKeyError.EXPIRED)
    try:
        preregistration = model.objects.using(database).get(id=preregistration_id)
    except (PreregistrationRealm.DoesNotExist, PreregistrationUser.DoesNotExist):
        return None
    if preregistration.status in (
        confirmation_settings.STATUS_REVOKED,
        confirmation_settings.STATUS_USED,
    ):
        raise ConfirmationKeyError(ConfirmationKeyError.EXPIRED)
    return preregistration, realm_creation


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

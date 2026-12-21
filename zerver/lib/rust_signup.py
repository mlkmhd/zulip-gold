from collections.abc import Callable
from os import environ

from django.contrib.contenttypes.models import ContentType
from django.db import connections, router
from django.db.backends.utils import CursorWrapper
from django.utils.timezone import now as timezone_now

from confirmation.models import (
    Confirmation,
    confirmation_url,
    default_confirmation_expiry_date,
    generate_key,
)
from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import MultiuseInvite, PreregistrationUser, Realm

_flag = "ZULIP_RUST_SIGNUP_CONFIRMATION_WRITE"
_contract = "SIGNUP_CONFIRMATION_WRITE_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_write_native: Callable[[CursorWrapper, dict[str, object]], None] | None = (
    getattr(_module, "write_signup_confirmation", None)
    if getattr(_module, _contract, None) == 2
    else None
)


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

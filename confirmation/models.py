# Copyright: (c) 2008, Jarek Zgoda <jarek.zgoda@gmail.com>

__revision__ = "$Id: models.py 28 2009-10-22 15:03:02Z jarek.zgoda $"
import secrets
from base64 import b32encode
from collections.abc import Callable, Mapping
from datetime import datetime, timedelta
from os import environ
from typing import TypeAlias, TypeVar, Union, cast
from urllib.parse import urljoin

from django.conf import settings
from django.contrib.contenttypes.fields import GenericForeignKey
from django.contrib.contenttypes.models import ContentType
from django.db import connections, models, router, transaction
from django.db.backends.utils import CursorWrapper
from django.db.models import CASCADE
from django.db.models.signals import post_init, post_save, pre_init, pre_save
from django.http import HttpRequest, HttpResponse
from django.template.response import TemplateResponse
from django.urls import reverse
from django.utils.timezone import now as timezone_now
from typing_extensions import override

from confirmation import settings as confirmation_settings
from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.lib.types import UNSET, Unset
from zerver.models import (
    EmailChangeStatus,
    MultiuseInvite,
    PreregistrationRealm,
    PreregistrationUser,
    Realm,
    RealmReactivationStatus,
    UserProfile,
)
from zerver.models.prereg_users import RealmCreationStatus

if settings.ZILENCER_ENABLED:
    from zilencer.models import (
        PreregistrationRemoteRealmBillingUser,
        PreregistrationRemoteServerBillingUser,
    )


class ConfirmationKeyError(Exception):
    WRONG_LENGTH = 1
    EXPIRED = 2
    DOES_NOT_EXIST = 3

    def __init__(self, error_type: int) -> None:
        super().__init__()
        self.error_type = error_type


def render_confirmation_key_error(
    request: HttpRequest, exception: ConfirmationKeyError
) -> HttpResponse:
    if exception.error_type == ConfirmationKeyError.WRONG_LENGTH:
        return TemplateResponse(request, "confirmation/link_malformed.html", status=404)
    if exception.error_type == ConfirmationKeyError.EXPIRED:
        return TemplateResponse(request, "confirmation/link_expired.html", status=404)
    return TemplateResponse(request, "confirmation/link_does_not_exist.html", status=404)


def generate_key() -> str:
    # 24 characters * 5 bits of entropy/character = 120 bits of entropy
    return b32encode(secrets.token_bytes(15)).decode().lower()


NoZilencerConfirmationObjT: TypeAlias = (
    MultiuseInvite
    | PreregistrationRealm
    | PreregistrationUser
    | EmailChangeStatus
    | UserProfile
    | RealmReactivationStatus
    | RealmCreationStatus
)
ZilencerConfirmationObjT: TypeAlias = Union[
    NoZilencerConfirmationObjT,
    "PreregistrationRemoteServerBillingUser",
    "PreregistrationRemoteRealmBillingUser",
]

ConfirmationObjT: TypeAlias = NoZilencerConfirmationObjT | ZilencerConfirmationObjT
NativeConfirmationReader: TypeAlias = Callable[
    [CursorWrapper, str, list[int]], tuple[int, int, datetime | None, str] | None
]
ConfirmationModel = TypeVar("ConfirmationModel", bound=models.Model)


def load_confirmation_reader(
    flag: str,
    *,
    contract: str = "SIGNUP_CONFIRMATION_READ_API",
    function: str = "read_signup_confirmation",
) -> NativeConfirmationReader | None:
    if environ.get(flag) != "1":
        return None
    module = load_native_contract(flag, contract)
    if getattr(module, contract, None) != 1:
        return None
    return getattr(module, function, None)


_account_read_native = load_confirmation_reader("ZULIP_RUST_ACCOUNT_CONFIRMATION_READ")
_unsubscribe_read_native = load_confirmation_reader(
    "ZULIP_RUST_UNSUBSCRIBE_CONFIRMATION_READ",
    contract="UNSUBSCRIBE_CONFIRMATION_READ_API",
    function="read_unsubscribe_confirmation",
)
_invitation_write_flag = "ZULIP_RUST_INVITATION_CONFIRMATION_WRITE"
_invitation_write_contract = "INVITATION_CONFIRMATION_WRITE_API"
_invitation_write_backend = (
    load_native_contract(_invitation_write_flag, _invitation_write_contract)
    if environ.get(_invitation_write_flag) == "1"
    else None
)
_write_invitation_confirmation: (
    Callable[[CursorWrapper, tuple[int, int, datetime, str, datetime | None, int, int]], int] | None
) = (
    getattr(_invitation_write_backend, "insert_invitation_confirmation", None)
    if getattr(_invitation_write_backend, _invitation_write_contract, None) == 1
    else None
)


def try_read_native_confirmation(
    read_native: NativeConfirmationReader | None,
    key: str,
    models_by_type: Mapping[int, type[ConfirmationModel]],
) -> tuple[ConfirmationModel, int] | None:
    if (
        read_native is None
        or router.routers
        or not is_exact_runtime_type(key, str)
        or len(key) not in (24, 40)
        or not key.isascii()
        or not key.isalnum()
    ):
        return None
    database = router.db_for_read(Confirmation)
    connection = connections[database]
    if connection.vendor != "postgresql":
        return None
    with connection.cursor() as cursor:
        lookup = read_native(cursor, key, list(models_by_type))
    if lookup is None:
        return None

    object_id, confirmation_type, expiry_date, object_type = lookup
    model = models_by_type.get(confirmation_type)
    if model is None or object_type != model._meta.model_name:
        return None
    _check_confirmation_expiry(expiry_date)
    obj = model._base_manager.using(database).filter(pk=object_id).first()
    if obj is None:
        return None
    return obj, confirmation_type


def _check_confirmation_expiry(expiry_date: datetime | None) -> None:
    if expiry_date is not None and timezone_now() > expiry_date:
        raise ConfirmationKeyError(ConfirmationKeyError.EXPIRED)


def check_confirmation_status(obj: ConfirmationObjT, *, allow_used: bool = False) -> None:
    forbidden_statuses = {confirmation_settings.STATUS_REVOKED}
    if not allow_used:
        forbidden_statuses.add(confirmation_settings.STATUS_USED)

    if hasattr(obj, "status") and obj.status in forbidden_statuses:
        # Confirmations where the object has the status attribute are one-time use
        # and are marked after being revoked (or used).
        raise ConfirmationKeyError(ConfirmationKeyError.EXPIRED)


def get_object_from_key(
    confirmation_key: str,
    confirmation_types: list[int],
    *,
    mark_object_used: bool,
    allow_used: bool = False,
) -> ConfirmationObjT:
    """Access a confirmation object from one of the provided confirmation
    types with the provided key.

    The mark_object_used parameter determines whether to mark the
    confirmation object as used (which generally prevents it from
    being used again). It should always be False for MultiuseInvite
    objects, since they are intended to be used multiple times.

    By default, used confirmation objects cannot be used again as part
    of their security model.
    """

    # Confirmation keys used to be 40 characters
    if len(confirmation_key) not in (24, 40):
        raise ConfirmationKeyError(ConfirmationKeyError.WRONG_LENGTH)
    lookup: tuple[ConfirmationObjT, int] | None = None
    if len(confirmation_types) == 1:
        confirmation_type = confirmation_types[0]
        if (
            confirmation_type == Confirmation.UNSUBSCRIBE
            and _unsubscribe_read_native is not None
            and not mark_object_used
            and not any(
                signal.has_listeners(model)
                for model in (Confirmation, ContentType)
                for signal in (pre_init, post_init)
            )
        ):
            lookup = try_read_native_confirmation(
                _unsubscribe_read_native, confirmation_key, {Confirmation.UNSUBSCRIBE: UserProfile}
            )
        elif _account_read_native is not None:
            account_model = _ACCOUNT_CONFIRMATION_MODELS.get(confirmation_type)
            if account_model is not None:
                lookup = try_read_native_confirmation(
                    _account_read_native, confirmation_key, {confirmation_type: account_model}
                )

    if lookup is None:
        try:
            confirmation = Confirmation.objects.get(
                confirmation_key=confirmation_key, type__in=confirmation_types
            )
        except Confirmation.DoesNotExist:
            raise ConfirmationKeyError(ConfirmationKeyError.DOES_NOT_EXIST)
        _check_confirmation_expiry(confirmation.expiry_date)
        obj = confirmation.content_object
        assert obj is not None
        confirmation_type = confirmation.type
    else:
        obj, confirmation_type = lookup

    check_confirmation_status(obj, allow_used=allow_used)

    if mark_object_used:
        # MultiuseInvite objects do not use the STATUS_USED status, since they are
        # intended to be used more than once.
        assert confirmation_type != Confirmation.MULTIUSE_INVITE
        assert hasattr(obj, "status")
        obj.status = getattr(settings, "STATUS_USED", 1)
        obj.save(update_fields=["status"])
    return obj


def default_confirmation_expiry_date(confirmation_type: int, date_sent: datetime) -> datetime:
    return date_sent + timedelta(days=_properties[confirmation_type].validity_in_days)


def _try_create_invitation_confirmation(
    obj: ConfirmationObjT,
    realm: Realm | None,
    confirmation_type: int,
    key: str,
    date_sent: datetime,
    expiry_date: datetime | None,
) -> "Confirmation | None":
    if _write_invitation_confirmation is None:
        return None

    model = _INVITATION_CONFIRMATION_MODELS.get(confirmation_type)
    if (
        model is None
        or not is_exact_runtime_type(obj, model)
        or realm is None
        or not is_exact_runtime_type(realm, Realm)
        or realm.id is None
        or obj.id is None
        or router.routers
        or any(
            signal.has_listeners(Confirmation)
            for signal in (pre_init, post_init, pre_save, post_save)
        )
    ):
        return None

    database = router.db_for_write(Confirmation)
    connection = connections[database]
    if (
        connection.vendor != "postgresql"
        or obj._state.db != database
        or realm._state.db != database
    ):
        return None

    confirmation = Confirmation(
        content_object=obj,
        date_sent=date_sent,
        confirmation_key=key,
        realm=realm,
        expiry_date=expiry_date,
        type=confirmation_type,
    )
    with transaction.mark_for_rollback_on_error(using=database), connection.cursor() as cursor:
        confirmation.id = _write_invitation_confirmation(
            cursor,
            (
                confirmation.content_type_id,
                confirmation.object_id,
                date_sent,
                key,
                expiry_date,
                realm.id,
                confirmation_type,
            ),
        )
    confirmation._state.adding = False
    confirmation._state.db = database
    return confirmation


def create_confirmation_object(
    obj: ConfirmationObjT,
    confirmation_type: int,
    *,
    validity_in_minutes: int | Unset | None = UNSET,
    no_associated_realm_object: bool = False,
) -> "Confirmation":
    # validity_in_minutes is an override for the default values which are
    # determined by the confirmation_type - its main purpose is for use
    # in tests which may want to have control over the exact expiration time.
    key = generate_key()

    # Some confirmation objects, like those for realm creation or those used
    # for the self-hosted management flows, are not associated with a realm
    # hosted by this Zulip server.
    if no_associated_realm_object:
        realm = None
    else:
        obj = cast(NoZilencerConfirmationObjT, obj)
        assert not isinstance(obj, PreregistrationRealm | RealmCreationStatus)
        realm = obj.realm

    current_time = timezone_now()
    expiry_date = None
    if not isinstance(validity_in_minutes, Unset):
        if validity_in_minutes is None:
            expiry_date = None
        else:
            expiry_date = current_time + timedelta(minutes=validity_in_minutes)
    else:
        expiry_date = default_confirmation_expiry_date(confirmation_type, current_time)

    confirmation = _try_create_invitation_confirmation(
        obj, realm, confirmation_type, key, current_time, expiry_date
    )
    if confirmation is not None:
        return confirmation

    return Confirmation.objects.create(
        content_object=obj,
        date_sent=current_time,
        confirmation_key=key,
        realm=realm,
        expiry_date=expiry_date,
        type=confirmation_type,
    )


def create_confirmation_link(
    obj: ConfirmationObjT,
    confirmation_type: int,
    *,
    validity_in_minutes: int | Unset | None = UNSET,
    url_args: Mapping[str, str] = {},
    no_associated_realm_object: bool = False,
) -> str:
    conf = create_confirmation_object(
        obj,
        confirmation_type,
        validity_in_minutes=validity_in_minutes,
        no_associated_realm_object=no_associated_realm_object,
    )
    result = confirmation_url_for(
        conf,
        url_args=url_args,
    )
    return result


def confirmation_url_for(confirmation_obj: "Confirmation", url_args: Mapping[str, str] = {}) -> str:
    return confirmation_url(
        confirmation_obj.confirmation_key, confirmation_obj.realm, confirmation_obj.type, url_args
    )


def confirmation_url(
    confirmation_key: str,
    realm: Realm | None,
    confirmation_type: int,
    url_args: Mapping[str, str] = {},
) -> str:
    url_args = dict(url_args)
    url_args["confirmation_key"] = confirmation_key
    return urljoin(
        settings.ROOT_DOMAIN_URI if realm is None else realm.url,
        reverse(_properties[confirmation_type].url_name, kwargs=url_args),
    )


class Confirmation(models.Model):
    content_type = models.ForeignKey(ContentType, on_delete=CASCADE)
    object_id = models.PositiveBigIntegerField(db_index=True)
    content_object = GenericForeignKey("content_type", "object_id")
    date_sent = models.DateTimeField(db_index=True)
    confirmation_key = models.CharField(max_length=40, db_index=True)
    expiry_date = models.DateTimeField(db_index=True, null=True)
    realm = models.ForeignKey(Realm, null=True, on_delete=CASCADE)

    # The following list is the set of valid types
    USER_REGISTRATION = 1
    INVITATION = 2
    EMAIL_CHANGE = 3
    UNSUBSCRIBE = 4
    SERVER_REGISTRATION = 5
    MULTIUSE_INVITE = 6
    NEW_REALM_USER_REGISTRATION = 7
    REALM_REACTIVATION = 8
    REMOTE_SERVER_BILLING_LEGACY_LOGIN = 9
    REMOTE_REALM_BILLING_LEGACY_LOGIN = 10
    CAN_CREATE_REALM = 11
    type = models.PositiveSmallIntegerField()

    class Meta:
        unique_together = ("type", "confirmation_key")
        indexes = [
            models.Index(fields=["content_type", "object_id"]),
        ]

    @override
    def __str__(self) -> str:
        return f"{self.content_object!r}"


_ACCOUNT_CONFIRMATION_MODELS: dict[int, type[EmailChangeStatus | RealmReactivationStatus]] = {
    Confirmation.EMAIL_CHANGE: EmailChangeStatus,
    Confirmation.REALM_REACTIVATION: RealmReactivationStatus,
}
_INVITATION_CONFIRMATION_MODELS: dict[int, type[PreregistrationUser | MultiuseInvite]] = {
    Confirmation.INVITATION: PreregistrationUser,
    Confirmation.MULTIUSE_INVITE: MultiuseInvite,
}


class ConfirmationType:
    def __init__(
        self,
        url_name: str,
        validity_in_days: int = settings.CONFIRMATION_LINK_DEFAULT_VALIDITY_DAYS,
    ) -> None:
        self.url_name = url_name
        self.validity_in_days = validity_in_days


_properties = {
    Confirmation.USER_REGISTRATION: ConfirmationType("get_prereg_key_and_redirect"),
    Confirmation.INVITATION: ConfirmationType(
        "get_prereg_key_and_redirect", validity_in_days=settings.INVITATION_LINK_VALIDITY_DAYS
    ),
    Confirmation.EMAIL_CHANGE: ConfirmationType("confirm_email_change_get"),
    Confirmation.UNSUBSCRIBE: ConfirmationType(
        "unsubscribe",
        validity_in_days=1000000,  # should never expire
    ),
    Confirmation.MULTIUSE_INVITE: ConfirmationType(
        "join", validity_in_days=settings.INVITATION_LINK_VALIDITY_DAYS
    ),
    Confirmation.CAN_CREATE_REALM: ConfirmationType(
        "create_realm", validity_in_days=settings.CAN_CREATE_REALM_LINK_VALIDITY_DAYS
    ),
    Confirmation.NEW_REALM_USER_REGISTRATION: ConfirmationType("get_prereg_key_and_redirect"),
    Confirmation.REALM_REACTIVATION: ConfirmationType("realm_reactivation_get"),
}
if settings.ZILENCER_ENABLED:
    _properties[Confirmation.REMOTE_SERVER_BILLING_LEGACY_LOGIN] = ConfirmationType(
        "remote_billing_legacy_server_from_login_confirmation_link"
    )
    _properties[Confirmation.REMOTE_REALM_BILLING_LEGACY_LOGIN] = ConfirmationType(
        "remote_realm_billing_from_login_confirmation_link"
    )


def one_click_unsubscribe_link(user_profile: UserProfile, email_type: str) -> str:
    """
    Generate a unique link that a logged-out user can visit to unsubscribe from
    Zulip e-mails without having to first log in.
    """
    return create_confirmation_link(
        user_profile, Confirmation.UNSUBSCRIBE, url_args={"email_type": email_type}
    )


def generate_realm_creation_url(by_admin: bool = False) -> str:
    from zerver.views.registration import prepare_realm_creation_url

    return prepare_realm_creation_url(presume_email_valid=by_admin)

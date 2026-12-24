from collections.abc import Callable
from datetime import datetime
from os import environ

from django.db import connections, router, transaction
from django.db.backends.utils import CursorWrapper
from django.db.models import Q
from django.db.models.signals import post_init, pre_init
from django.utils.timezone import now as timezone_now

from confirmation.models import Confirmation
from zerver.lib.event_types import InvitesChangedEvent
from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import MultiuseInvite, PreregistrationUser, Realm, UserProfile
from zerver.models.prereg_users import filter_to_valid_prereg_users
from zerver.tornado.django_api import send_event_on_commit

_audience_flag = "ZULIP_RUST_INVITATION_AUDIENCE_READ"
_audience_contract = "INVITATION_AUDIENCE_READ_API"
_audience_backend = (
    load_native_contract(_audience_flag, _audience_contract)
    if environ.get(_audience_flag) == "1"
    else None
)
_read_invitation_admins: Callable[[CursorWrapper, int, int, int], list[int]] | None = (
    getattr(_audience_backend, "read_invitation_admins", None)
    if getattr(_audience_backend, _audience_contract, None) == 1
    else None
)
_expiry_flag = "ZULIP_RUST_DEACTIVATED_USER_INVITATION_EXPIRY"
_expiry_contract = "DEACTIVATED_USER_INVITATION_EXPIRY_API"
_expiry_backend = (
    load_native_contract(_expiry_flag, _expiry_contract)
    if environ.get(_expiry_flag) == "1"
    else None
)
_write_invitation_expiry: Callable[[CursorWrapper, list[int], datetime], None] | None = (
    getattr(_expiry_backend, "expire_invitation_confirmations", None)
    if getattr(_expiry_backend, _expiry_contract, None) == 1
    else None
)


def _invitation_admin_ids(realm: Realm) -> list[int]:
    if (
        _read_invitation_admins is not None
        and is_exact_runtime_type(realm, Realm)
        and realm.id is not None
        and not router.routers
        and not pre_init.has_listeners(UserProfile)
        and not post_init.has_listeners(UserProfile)
    ):
        connection = connections[router.db_for_read(UserProfile)]
        if connection.vendor == "postgresql":
            with connection.cursor() as cursor:
                return _read_invitation_admins(
                    cursor,
                    realm.id,
                    UserProfile.ROLE_REALM_OWNER,
                    UserProfile.ROLE_REALM_ADMINISTRATOR,
                )

    return [user.id for user in realm.get_admin_users_and_bots()]


def notify_invites_changed(
    realm: Realm, *, changed_invite_referrer: UserProfile | None = None
) -> None:
    event = InvitesChangedEvent()
    recipient_ids = _invitation_admin_ids(realm)
    if changed_invite_referrer and changed_invite_referrer.id not in recipient_ids:
        recipient_ids.append(changed_invite_referrer.id)
    send_event_on_commit(realm, event, recipient_ids)


def get_valid_invite_confirmations_generated_by_user(
    user_profile: UserProfile,
) -> list[Confirmation]:
    prereg_user_ids = filter_to_valid_prereg_users(
        PreregistrationUser.objects.filter(referred_by=user_profile)
    ).values_list("id", flat=True)
    confirmations = list(
        Confirmation.objects.filter(type=Confirmation.INVITATION, object_id__in=prereg_user_ids)
    )

    multiuse_invite_ids = MultiuseInvite.objects.filter(referred_by=user_profile).values_list(
        "id", flat=True
    )
    confirmations += Confirmation.objects.filter(
        type=Confirmation.MULTIUSE_INVITE,
        object_id__in=multiuse_invite_ids,
    ).filter(Q(expiry_date__gte=timezone_now()) | Q(expiry_date=None))

    return confirmations


def _expire_invitation_confirmations(confirmations: list[Confirmation], expiry: datetime) -> None:
    for confirmation in confirmations:
        confirmation.expiry_date = expiry

    if _write_invitation_expiry is not None and confirmations and not router.routers:
        database = router.db_for_write(Confirmation)
        connection = connections[database]
        if (
            connection.vendor == "postgresql"
            and connection.in_atomic_block
            and all(
                is_exact_runtime_type(confirmation, Confirmation)
                and confirmation._state.db == database
                and not confirmation._state.adding
                for confirmation in confirmations
            )
        ):
            with transaction.atomic(using=database, savepoint=False), connection.cursor() as cursor:
                _write_invitation_expiry(
                    cursor, [confirmation.id for confirmation in confirmations], expiry
                )
            return

    Confirmation.objects.bulk_update(confirmations, ["expiry_date"])


def revoke_invites_generated_by_user(user_profile: UserProfile) -> None:
    confirmations = get_valid_invite_confirmations_generated_by_user(user_profile)
    _expire_invitation_confirmations(confirmations, timezone_now())
    if confirmations:
        notify_invites_changed(realm=user_profile.realm)

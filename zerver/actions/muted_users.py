from datetime import datetime

from django.db import transaction
from django.utils.timezone import now as timezone_now

from zerver.actions.message_flags import do_mark_muted_user_messages_as_read
from zerver.lib.event_types import MutedUser as MutedUserData
from zerver.lib.event_types import MutedUsersEvent
from zerver.lib.muted_users import add_user_mute, get_user_mutes
from zerver.lib.native_backend import load_native_contract
from zerver.models import MutedUser, RealmAuditLog, UserProfile
from zerver.models.realm_audit_logs import AuditLogEventType
from zerver.tornado.django_api import send_event_on_commit

_native_muted_user_presentation = load_native_contract(
    "ZULIP_RUST_PREPARED_MUTED_USER_PRESENTATION", "PREPARED_MUTED_USER_PRESENTATION_API"
)
_build_prepared_muted_users_event = getattr(
    _native_muted_user_presentation, "build_prepared_muted_users_event", None
)
_build_prepared_muted_user_audit = getattr(
    _native_muted_user_presentation, "build_prepared_muted_user_audit", None
)


def _muted_users_event(rows: list[MutedUserData]) -> MutedUsersEvent:
    if callable(_build_prepared_muted_users_event):
        return _build_prepared_muted_users_event(rows, MutedUsersEvent)
    return MutedUsersEvent(muted_users=rows)


def _muted_user_audit(user_id: int, *, unmuting: bool) -> dict[str, int]:
    if callable(_build_prepared_muted_user_audit):
        return _build_prepared_muted_user_audit(user_id, unmuting)
    return {"unmuted_user_id" if unmuting else "muted_user_id": user_id}


@transaction.atomic(durable=True)
def do_mute_user(
    user_profile: UserProfile,
    muted_user: UserProfile,
    date_muted: datetime | None = None,
) -> None:
    if date_muted is None:
        date_muted = timezone_now()
    add_user_mute(user_profile, muted_user, date_muted)
    do_mark_muted_user_messages_as_read(user_profile, muted_user)
    event = _muted_users_event(get_user_mutes(user_profile))
    send_event_on_commit(user_profile.realm, event, [user_profile.id])

    RealmAuditLog.objects.create(
        realm=user_profile.realm,
        acting_user=user_profile,
        modified_user=user_profile,
        event_type=AuditLogEventType.USER_MUTED,
        event_time=date_muted,
        extra_data=_muted_user_audit(muted_user.id, unmuting=False),
    )


@transaction.atomic(durable=True)
def do_unmute_user(mute_object: MutedUser) -> None:
    user_profile = mute_object.user_profile
    muted_user = mute_object.muted_user
    mute_object.delete()
    event = _muted_users_event(get_user_mutes(user_profile))
    send_event_on_commit(user_profile.realm, event, [user_profile.id])

    RealmAuditLog.objects.create(
        realm=user_profile.realm,
        acting_user=user_profile,
        modified_user=user_profile,
        event_type=AuditLogEventType.USER_UNMUTED,
        event_time=timezone_now(),
        extra_data=_muted_user_audit(muted_user.id, unmuting=True),
    )

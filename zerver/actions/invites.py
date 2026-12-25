import logging
from collections.abc import Callable, Collection, Sequence
from dataclasses import asdict, dataclass
from datetime import datetime, timedelta
from email.utils import format_datetime as email_format_datetime
from os import environ
from typing import Any, cast

from django.conf import settings
from django.contrib.contenttypes.models import ContentType
from django.db import DatabaseError, connections, router, transaction
from django.db.backends.base.base import BaseDatabaseWrapper
from django.db.backends.utils import CursorWrapper
from django.db.models import Q, QuerySet, Sum
from django.db.models.signals import m2m_changed, post_init, post_save, pre_init, pre_save
from django.utils.timezone import now as timezone_now
from django.utils.translation import gettext as _
from zxcvbn import zxcvbn

from analytics.lib.counts import COUNT_STATS, CountStat, do_increment_logging_stat
from analytics.models import RealmCount
from confirmation import settings as confirmation_settings
from confirmation.models import (
    Confirmation,
    confirmation_url_for,
    create_confirmation_link,
    create_confirmation_object,
)
from zerver.context_processors import common_context
from zerver.lib.email_validation import (
    get_existing_user_errors,
    get_realm_email_validator,
    validate_email_is_valid,
)
from zerver.lib.exceptions import InvitationError
from zerver.lib.invites import notify_invites_changed
from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.lib.queue import queue_event_on_commit
from zerver.lib.send_email import FromAddress, clear_scheduled_invitation_emails, send_future_email
from zerver.lib.timestamp import ceiling_to_day, datetime_to_timestamp
from zerver.lib.types import Invitee
from zerver.lib.utils import assert_is_not_none, unwrap_django_lazy_object
from zerver.models import (
    Message,
    MultiuseInvite,
    NamedUserGroup,
    PreregistrationUser,
    Realm,
    RealmAuditLog,
    Stream,
    UserProfile,
)
from zerver.models.prereg_users import filter_to_valid_prereg_users
from zerver.models.realm_audit_logs import AuditLogEventType

_invite_count_flag = "ZULIP_RUST_INVITE_COUNT_READ"
_invite_count_contract = "INVITE_COUNT_READ_API"
_invite_count_backend = (
    load_native_contract(_invite_count_flag, _invite_count_contract)
    if environ.get(_invite_count_flag) == "1"
    else None
)
_recent_realm_invite_count: Callable[[CursorWrapper, int, datetime], int] | None = (
    getattr(_invite_count_backend, "count_realm_invites", None)
    if getattr(_invite_count_backend, _invite_count_contract, None) == 1
    else None
)
_recent_new_realm_invite_count: Callable[[CursorWrapper, datetime, int, datetime], int] | None = (
    getattr(_invite_count_backend, "count_new_realm_invites", None)
    if getattr(_invite_count_backend, _invite_count_contract, None) == 1
    else None
)
_invite_count_write_flag = "ZULIP_RUST_INVITE_COUNT_WRITE"
_invite_count_write_contract = "INVITE_COUNT_WRITE_API"
_invite_count_write_backend = (
    load_native_contract(_invite_count_write_flag, _invite_count_write_contract)
    if environ.get(_invite_count_write_flag) == "1"
    else None
)
_increment_invite_count: Callable[[CursorWrapper, int, str, datetime], None] | None = (
    getattr(_invite_count_write_backend, "increment_invite_count", None)
    if getattr(_invite_count_write_backend, _invite_count_write_contract, None) == 1
    else None
)
_preregistration_write_flag = "ZULIP_RUST_INVITATION_PREREGISTRATION_WRITE"
_preregistration_write_contract = "INVITATION_PREREGISTRATION_WRITE_API"
_preregistration_write_backend = (
    load_native_contract(_preregistration_write_flag, _preregistration_write_contract)
    if environ.get(_preregistration_write_flag) == "1"
    else None
)
_write_invitation_preregistration: Callable[[CursorWrapper, dict[str, object]], int] | None = (
    getattr(_preregistration_write_backend, "insert_invitation_preregistration", None)
    if getattr(_preregistration_write_backend, _preregistration_write_contract, None) == 1
    else None
)
_multiuse_write_flag = "ZULIP_RUST_MULTIUSE_INVITATION_WRITE"
_multiuse_write_contract = "MULTIUSE_INVITATION_WRITE_API"
_multiuse_write_backend = (
    load_native_contract(_multiuse_write_flag, _multiuse_write_contract)
    if environ.get(_multiuse_write_flag) == "1"
    else None
)
_write_multiuse_invitation: Callable[[CursorWrapper, dict[str, object]], int] | None = (
    getattr(_multiuse_write_backend, "insert_multiuse_invitation", None)
    if getattr(_multiuse_write_backend, _multiuse_write_contract, None) == 1
    else None
)
_revocation_flag = "ZULIP_RUST_INVITATION_REVOCATION_WRITE"
_revocation_contract = "INVITATION_REVOCATION_WRITE_API"
_revocation_backend = (
    load_native_contract(_revocation_flag, _revocation_contract)
    if environ.get(_revocation_flag) == "1"
    else None
)
_write_revoked_invitation_status: Callable[[CursorWrapper, int, int, bool], bool] | None = (
    getattr(_revocation_backend, "update_revoked_invitation_status", None)
    if getattr(_revocation_backend, _revocation_contract, None) == 1
    else None
)
_write_invitation_revocation_audit: Callable[[CursorWrapper, dict[str, object]], None] | None = (
    getattr(_revocation_backend, "insert_invitation_revocation_audit", None)
    if getattr(_revocation_backend, _revocation_contract, None) == 1
    else None
)


def _invite_count_connection() -> BaseDatabaseWrapper | None:
    if router.routers:
        return None
    connection = connections[router.db_for_read(RealmCount)]
    return connection if connection.vendor == "postgresql" else None


def estimate_recent_invites(realms: Collection[Realm] | QuerySet[Realm], *, days: int) -> int:
    """An upper bound on the number of invites sent in the last `days` days"""
    cutoff = timezone_now() - timedelta(days=days)
    if (
        _recent_realm_invite_count is not None
        and type(realms) is list
        and len(realms) == 1
        and type(realms[0]) is Realm
        and realms[0].id is not None
        and (connection := _invite_count_connection()) is not None
    ):
        with connection.cursor() as cursor:
            return _recent_realm_invite_count(cursor, realms[0].id, cutoff)

    recent_invites = RealmCount.objects.filter(
        realm__in=realms,
        property="invites_sent::day",
        # It's important to filter on this even though the count
        # doesn't use subgroup, so that we use the index.
        subgroup=None,
        end_time__gte=cutoff,
    ).aggregate(Sum("value"))["value__sum"]
    if recent_invites is None:
        return 0
    return recent_invites


def _estimate_recent_new_realm_invites(
    created_since: datetime, default_max: int, *, days: int
) -> int:
    if (
        _recent_new_realm_invite_count is not None
        and (connection := _invite_count_connection()) is not None
    ):
        cutoff = timezone_now() - timedelta(days=days)
        with connection.cursor() as cursor:
            return _recent_new_realm_invite_count(cursor, created_since, default_max, cutoff)

    new_realms = Realm.objects.filter(
        date_created__gte=created_since, _max_invites__lte=default_max
    )
    return estimate_recent_invites(new_realms, days=days)


def too_many_recent_realm_invites(realm: Realm, num_invitees: int) -> bool:
    # Basic check that we're blow the realm-set limit
    recent_invites = estimate_recent_invites([realm], days=1)
    if num_invitees + recent_invites > realm.max_invites:
        return True

    if realm.plan_type != Realm.PLAN_TYPE_LIMITED:
        return False
    if realm.max_invites != settings.INVITES_DEFAULT_REALM_DAILY_MAX:
        return False

    # If they're a non-paid plan with default invitation limits,
    # we further limit how many invitations can be sent in a day
    # as a function of how many current users they have. The
    # allowed ratio has some heuristics to lock down likely-spammy
    # realms.  This ratio likely only matters for the first
    # handful of invites; if those users accept, then the realm is
    # unlikely to hit these limits.  If a real realm hits them,
    # the resulting message suggests that they contact support if
    # they have a real use case.
    warning_flags = []
    if zxcvbn(realm.string_id)["score"] == 4:
        # Very high entropy realm names are suspicious
        warning_flags.append("random-realm-name")

    if not realm.description:
        warning_flags.append("no-realm-description")

    if realm.icon_source == Realm.ICON_FROM_GRAVATAR:
        warning_flags.append("no-realm-icon")

    if realm.date_created >= timezone_now() - timedelta(hours=1):
        warning_flags.append("realm-created-in-last-hour")

    current_user_count = UserProfile.objects.filter(
        realm=realm, is_bot=False, is_active=True
    ).count()
    if current_user_count == 1:
        warning_flags.append("only-one-user")

    estimated_sent = RealmCount.objects.filter(
        realm=realm, property="messages_sent:message_type:day"
    ).aggregate(messages=Sum("value"))
    if (
        not estimated_sent["messages"]
        # Only after we've done the rough-estimate check, take the
        # time to do the exact check:
        and not Message.objects.filter(
            # Uses index: zerver_message_realm_sender_recipient (prefix)
            realm=realm,
            sender__is_bot=False,
        ).exists()
    ):
        warning_flags.append("no-messages-sent")

    if len(warning_flags) == 6:
        permitted_ratio = 2
    elif len(warning_flags) >= 3:
        permitted_ratio = 3
    else:
        permitted_ratio = 5

    ratio = (num_invitees + recent_invites) / current_user_count
    logging.log(
        logging.WARNING if ratio > permitted_ratio else logging.INFO,
        "%s (!: %s) inviting %d more, have %d recent, but only %d current users.  Ratio %.1f, %d allowed",
        realm.string_id,
        ",".join(warning_flags),
        num_invitees,
        recent_invites,
        current_user_count,
        ratio,
        permitted_ratio,
    )
    return ratio > permitted_ratio


def check_invite_limit(realm: Realm, num_invitees: int) -> None:
    """Discourage using invitation emails as a vector for carrying spam."""
    msg = _(
        "To protect users, Zulip limits the number of invitations you can send in one day. Because you have reached the limit, no invitations were sent."
    )
    if not settings.OPEN_REALM_CREATION:
        return

    if too_many_recent_realm_invites(realm, num_invitees):
        raise InvitationError(
            msg,
            [],
            sent_invitations=False,
            daily_limit_reached=True,
        )

    default_max = settings.INVITES_DEFAULT_REALM_DAILY_MAX
    newrealm_age = timedelta(days=settings.INVITES_NEW_REALM_DAYS)
    if realm.date_created <= timezone_now() - newrealm_age:
        # If this isn't a "newly-created" realm, we're done. The
        # remaining code applies an aggregate limit across all
        # "new" realms, to address sudden bursts of spam realms.
        return

    if realm.max_invites > default_max:
        # If a user is on a realm where we've bumped up
        # max_invites, then we exempt them from invite limits.
        return

    created_since = timezone_now() - newrealm_age
    for days, count in settings.INVITES_NEW_REALM_LIMIT_DAYS:
        recent_invites = _estimate_recent_new_realm_invites(created_since, default_max, days=days)
        if num_invitees + recent_invites > count:
            raise InvitationError(
                msg,
                [],
                sent_invitations=False,
                daily_limit_reached=True,
            )


def _invitation_write_connection(
    invitation: PreregistrationUser | MultiuseInvite,
    streams: Collection[Stream],
    user_groups: Collection[NamedUserGroup],
) -> BaseDatabaseWrapper | None:
    model = type(invitation)
    if (
        invitation.id is not None
        or invitation.realm_id is None
        or invitation.referred_by_id is None
        or router.routers
        or pre_save.has_listeners(model)
        or post_save.has_listeners(model)
        or m2m_changed.has_listeners(model.streams.through)
        or m2m_changed.has_listeners(model.groups.through)
        or type(streams) not in (list, tuple)
        or type(user_groups) not in (list, tuple)
    ):
        return None

    database = router.db_for_write(model, instance=invitation)
    connection = connections[database]
    if (
        connection.vendor != "postgresql"
        or not connection.in_atomic_block
        or invitation._state.db != database
    ):
        return None
    if not all(
        is_exact_runtime_type(stream, Stream)
        and stream.id is not None
        and stream._state.db == database
        for stream in streams
    ):
        return None
    if not all(
        is_exact_runtime_type(group, NamedUserGroup)
        and group.id is not None
        and group._state.db == database
        for group in user_groups
    ):
        return None
    return connection


def _try_write_invitation_preregistration(
    prereg_user: PreregistrationUser,
    streams: Collection[Stream],
    user_groups: Collection[NamedUserGroup],
) -> bool:
    if _write_invitation_preregistration is None:
        return False
    connection = _invitation_write_connection(prereg_user, streams, user_groups)
    if connection is None:
        return False

    invited_at = PreregistrationUser._meta.get_field("invited_at").pre_save(prereg_user, add=True)
    fields = {
        "email": prereg_user.email,
        "full_name": prereg_user.full_name,
        "full_name_validated": prereg_user.full_name_validated,
        "referred_by": prereg_user.referred_by_id,
        "notify_referrer_on_join": prereg_user.notify_referrer_on_join,
        "invited_at": invited_at,
        "realm_creation": prereg_user.realm_creation,
        "welcome_text": prereg_user.welcome_message_custom_text,
        "password_required": prereg_user.password_required,
        "status": prereg_user.status,
        "realm": prereg_user.realm_id,
        "role": prereg_user.invited_as,
        "multiuse_invite": prereg_user.multiuse_invite_id,
        "created_user": prereg_user.created_user_id,
        "include_defaults": prereg_user.include_realm_default_subscriptions,
        "is_realm_importer": prereg_user.is_realm_importer,
        "external_auth_method_name": prereg_user.external_auth_method_name,
        "external_auth_id": prereg_user.external_auth_id,
        "streams": [stream.id for stream in streams],
        "groups": [group.id for group in user_groups],
    }
    with (
        transaction.mark_for_rollback_on_error(using=connection.alias),
        connection.cursor() as cursor,
    ):
        prereg_user.id = _write_invitation_preregistration(cursor, fields)
    prereg_user._state.adding = False
    prereg_user._state.db = connection.alias
    return True


@transaction.atomic(durable=True)
def do_invite_users(
    user_profile: UserProfile,
    invitees: Collection[Invitee],
    streams: Collection[Stream],
    notify_referrer_on_join: bool = True,
    user_groups: Collection[NamedUserGroup] = [],
    *,
    invite_expires_in_minutes: int | None,
    include_realm_default_subscriptions: bool,
    invite_as: int = PreregistrationUser.INVITE_AS["MEMBER"],
    welcome_message_custom_text: str | None = None,
) -> list[tuple[str, str, bool]]:
    num_invites = len(invitees)

    # Lock the realm, since we need to not race with other invitations
    realm = Realm.objects.select_for_update(no_key=True).get(id=user_profile.realm_id)
    check_invite_limit(realm, num_invites)

    if settings.BILLING_ENABLED:
        from corporate.lib.registration import check_spare_licenses_available_for_inviting_new_users

        if invite_as == PreregistrationUser.INVITE_AS["GUEST_USER"]:
            check_spare_licenses_available_for_inviting_new_users(
                realm, extra_guests_count=num_invites
            )
        else:
            check_spare_licenses_available_for_inviting_new_users(
                realm, extra_non_guests_count=num_invites
            )

    if not realm.invite_required:
        # Inhibit joining an open realm to send spam invitations.
        min_age = timedelta(days=settings.INVITES_MIN_USER_AGE_DAYS)
        if user_profile.date_joined > timezone_now() - min_age and not user_profile.is_realm_admin:
            raise InvitationError(
                _(
                    "Your account is too new to send invites for this organization. "
                    "Ask an organization admin, or a more experienced user."
                ),
                [],
                sent_invitations=False,
            )

    good_invitees: set[Invitee] = set()
    errors: list[tuple[str, str, bool]] = []
    validate_email_allowed_in_realm = get_realm_email_validator(realm)
    for invitee in invitees:
        email_error = validate_email_is_valid(
            invitee.email,
            validate_email_allowed_in_realm,
        )

        if email_error:
            errors.append((invitee.email, email_error, False))
        else:
            good_invitees.add(invitee)

    """
    good_invitees are invitee names and emails that look ok so far,
    but we still need to make sure they're not
    gonna conflict with existing users
    """
    error_dict = get_existing_user_errors(
        realm, {invitee.email for invitee in good_invitees}, allow_inactive_mirror_dummies=True
    )

    skipped: list[tuple[str, str, bool]] = []
    for email in error_dict:
        msg, deactivated = error_dict[email]
        skipped.append((email, msg, deactivated))
        good_invitees = {item for item in good_invitees if item.email != email}

    validated_invitees = list(good_invitees)

    if errors:
        raise InvitationError(
            _("Some emails did not validate, so we didn't send any invitations."),
            errors + skipped,
            sent_invitations=False,
        )

    if skipped and len(skipped) == len(invitees):
        # All e-mails were skipped, so we didn't actually invite anyone.
        raise InvitationError(
            _("We weren't able to invite anyone."), skipped, sent_invitations=False
        )

    # Now that we are past all the possible errors, we actually create
    # the PreregistrationUser objects and trigger the email invitations.
    for validated_invitee in validated_invitees:
        # The logged in user is the referrer.
        prereg_user = PreregistrationUser(
            email=validated_invitee.email,
            # We include a name if specified in the invitation request, but leave full_name_validated=False,
            # so the receiving user can spell their name as they like after accepting the invitation.
            full_name=validated_invitee.full_name,
            referred_by=user_profile,
            invited_as=invite_as,
            realm=realm,
            include_realm_default_subscriptions=include_realm_default_subscriptions,
            notify_referrer_on_join=notify_referrer_on_join,
            welcome_message_custom_text=welcome_message_custom_text,
        )
        if not _try_write_invitation_preregistration(prereg_user, streams, user_groups):
            prereg_user.save()
            stream_ids = [stream.id for stream in streams]
            prereg_user.streams.set(stream_ids)
            group_ids = [group.id for group in user_groups]
            prereg_user.groups.set(group_ids)

        confirmation = create_confirmation_object(
            prereg_user, Confirmation.INVITATION, validity_in_minutes=invite_expires_in_minutes
        )
        do_send_user_invite_email(
            prereg_user,
            confirmation=confirmation,
            invite_expires_in_minutes=invite_expires_in_minutes,
        )

    notify_invites_changed(realm, changed_invite_referrer=user_profile)

    return skipped


def get_invitation_expiry_date(confirmation_obj: Confirmation) -> int | None:
    expiry_date = confirmation_obj.expiry_date
    if expiry_date is None:
        return expiry_date
    return datetime_to_timestamp(expiry_date)


@dataclass
class PreregistrationInviteData:
    email: str
    invited_by_user_id: int
    invited: int
    expiry_date: int | None
    id: int
    invited_as: int
    is_multiuse: bool
    notify_referrer_on_join: bool


@dataclass
class MultiuseInviteData:
    invited_by_user_id: int
    invited: int
    expiry_date: int | None
    id: int
    link_url: str
    invited_as: int
    is_multiuse: bool


_invitation_list_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_INVITATION_LIST", "PREPARED_INVITATION_LIST_API"
)
_assemble_prepared_invitation_list = getattr(
    _invitation_list_backend, "assemble_prepared_invitation_list", None
)
_email_invite_list_flag = "ZULIP_RUST_EMAIL_INVITATION_LIST_READ"
_email_invite_list_contract = "EMAIL_INVITATION_LIST_READ_API"
_email_invite_list_backend = (
    load_native_contract(_email_invite_list_flag, _email_invite_list_contract)
    if environ.get(_email_invite_list_flag) == "1"
    else None
)
_read_email_invitation_expiries: (
    Callable[[CursorWrapper, int, list[int], list[int]], dict[int, datetime | None]] | None
) = (
    getattr(_email_invite_list_backend, "read_email_invitation_expiries", None)
    if getattr(_email_invite_list_backend, _email_invite_list_contract, None) == 1
    else None
)
_multiuse_list_flag = "ZULIP_RUST_MULTIUSE_INVITATION_LIST_READ"
_multiuse_list_contract = "MULTIUSE_INVITATION_LIST_READ_API"
_multiuse_list_backend = (
    load_native_contract(_multiuse_list_flag, _multiuse_list_contract)
    if environ.get(_multiuse_list_flag) == "1"
    else None
)
_read_multiuse_invitation_details: (
    Callable[[CursorWrapper, list[int]], dict[int, tuple[int, int, int]]] | None
) = (
    getattr(_multiuse_list_backend, "read_multiuse_invitation_details", None)
    if getattr(_multiuse_list_backend, _multiuse_list_contract, None) == 1
    else None
)


def _assemble_invitation_list(
    invites: list[PreregistrationInviteData | MultiuseInviteData],
) -> list[dict[str, Any]]:
    native = _assemble_prepared_invitation_list
    if native is not None:
        result = cast(
            "list[dict[str, Any]] | None",
            native(invites, PreregistrationInviteData, MultiuseInviteData),
        )
        if result is not None:
            return result
    return [asdict(invite) for invite in invites]


def _email_invitation_expiries(
    invitees: list[PreregistrationUser],
) -> dict[int, datetime | None]:
    if (
        _read_email_invitation_expiries is None
        or not invitees
        or router.routers
        or any(
            signal.has_listeners(model)
            for model in (Confirmation, PreregistrationUser, UserProfile)
            for signal in (pre_init, post_init)
        )
    ):
        return {}
    database = router.db_for_read(Confirmation)
    connection = connections[database]
    if connection.vendor != "postgresql" or any(
        invitee._state.db != database for invitee in invitees
    ):
        return {}

    referrers = {
        invitee.id: invitee.referred_by_id
        for invitee in invitees
        if invitee.referred_by_id is not None
    }
    content_type = ContentType.objects.db_manager(database).get_for_model(PreregistrationUser)
    with connection.cursor() as cursor:
        return _read_email_invitation_expiries(
            cursor, content_type.id, list(referrers), list(referrers.values())
        )


def _multiuse_invitation_details(
    confirmations: list[Confirmation],
) -> dict[int, tuple[int, int, int]]:
    if (
        _read_multiuse_invitation_details is None
        or not confirmations
        or router.routers
        or any(
            signal.has_listeners(model)
            for model in (Confirmation, MultiuseInvite, UserProfile)
            for signal in (pre_init, post_init)
        )
    ):
        return {}
    database = router.db_for_read(MultiuseInvite)
    connection = connections[database]
    if connection.vendor != "postgresql" or any(
        confirmation._state.db != database for confirmation in confirmations
    ):
        return {}
    with connection.cursor() as cursor:
        return _read_multiuse_invitation_details(
            cursor, [confirmation.object_id for confirmation in confirmations]
        )


def do_get_invites_controlled_by_user(user_profile: UserProfile) -> list[dict[str, Any]]:
    """
    Returns a list of dicts representing invitations that can be controlled by user_profile.
    This isn't necessarily the same as all the invitations generated by the user, as administrators
    can control also invitations that they did not themselves create.
    """
    if user_profile.is_realm_admin:
        prereg_users = filter_to_valid_prereg_users(
            PreregistrationUser.objects.filter(realm=user_profile.realm, referred_by__isnull=False)
        )
    else:
        prereg_users = filter_to_valid_prereg_users(
            PreregistrationUser.objects.filter(referred_by=user_profile)
        )

    invites: list[PreregistrationInviteData | MultiuseInviteData] = []

    email_invitees = list(prereg_users)
    expiry_dates = _email_invitation_expiries(email_invitees)
    for invitee in email_invitees:
        referrer_id = invitee.referred_by_id
        if referrer_id is None or invitee.id not in expiry_dates:
            assert invitee.referred_by is not None
            referrer_id = invitee.referred_by.id
            expiry_date = get_invitation_expiry_date(invitee.confirmation.get())
        else:
            expiry = expiry_dates[invitee.id]
            expiry_date = None if expiry is None else datetime_to_timestamp(expiry)
        invites.append(
            PreregistrationInviteData(
                email=invitee.email,
                invited_by_user_id=referrer_id,
                invited=datetime_to_timestamp(invitee.invited_at),
                expiry_date=expiry_date,
                id=invitee.id,
                invited_as=invitee.invited_as,
                is_multiuse=False,
                notify_referrer_on_join=invitee.notify_referrer_on_join,
            )
        )

    if user_profile.is_realm_admin:
        multiuse_invite_ids = (
            MultiuseInvite.objects.filter(realm=user_profile.realm)
            .exclude(status=confirmation_settings.STATUS_REVOKED)
            .values_list("id", flat=True)
        )
        multiuse_confirmation_objs = Confirmation.objects.filter(
            realm=user_profile.realm,
            type=Confirmation.MULTIUSE_INVITE,
            content_type=ContentType.objects.get_for_model(MultiuseInvite),
            object_id__in=multiuse_invite_ids,
        ).filter(Q(expiry_date__gte=timezone_now()) | Q(expiry_date=None))
    else:
        multiuse_invite_ids = (
            MultiuseInvite.objects.filter(referred_by=user_profile)
            .exclude(status=confirmation_settings.STATUS_REVOKED)
            .values_list("id", flat=True)
        )
        multiuse_confirmation_objs = Confirmation.objects.filter(
            type=Confirmation.MULTIUSE_INVITE,
            content_type=ContentType.objects.get_for_model(MultiuseInvite),
            object_id__in=multiuse_invite_ids,
        ).filter(Q(expiry_date__gte=timezone_now()) | Q(expiry_date=None))

    confirmations = list(multiuse_confirmation_objs)
    invitation_details = _multiuse_invitation_details(confirmations)
    for confirmation_obj in confirmations:
        invite_id = confirmation_obj.object_id
        details = invitation_details.get(invite_id)
        if details is None:
            invite = confirmation_obj.content_object
            assert invite is not None
            assert invite.status != confirmation_settings.STATUS_REVOKED
            inviter_id, invited_as = invite.referred_by.id, invite.invited_as
        else:
            inviter_id, invited_as, status = details
            assert status != confirmation_settings.STATUS_REVOKED

        invites.append(
            MultiuseInviteData(
                invited_by_user_id=inviter_id,
                invited=datetime_to_timestamp(confirmation_obj.date_sent),
                expiry_date=get_invitation_expiry_date(confirmation_obj),
                id=invite_id,
                link_url=confirmation_url_for(confirmation_obj),
                invited_as=invited_as,
                is_multiuse=True,
            )
        )
    return _assemble_invitation_list(invites)


def _try_write_multiuse_invitation(
    invite: MultiuseInvite,
    invited_as: int,
    streams: Sequence[Stream],
    user_groups: Sequence[NamedUserGroup],
) -> bool:
    if _write_multiuse_invitation is None or not is_exact_runtime_type(invited_as, int):
        return False
    connection = _invitation_write_connection(invite, streams, user_groups)
    if connection is None:
        return False

    fields = {
        "realm": invite.realm_id,
        "referred_by": invite.referred_by_id,
        "role": invited_as,
        "include_defaults": invite.include_realm_default_subscriptions,
        "welcome_text": invite.welcome_message_custom_text,
        "status": invite.status,
        "streams": [stream.id for stream in streams],
        "groups": [group.id for group in user_groups],
    }
    with (
        transaction.mark_for_rollback_on_error(using=connection.alias),
        connection.cursor() as cursor,
    ):
        invite.id = _write_multiuse_invitation(cursor, fields)
    invite.invited_as = invited_as
    invite._state.adding = False
    invite._state.db = connection.alias
    return True


@transaction.atomic(durable=True)
def do_create_multiuse_invite_link(
    referred_by: UserProfile,
    invited_as: int,
    invite_expires_in_minutes: int | None,
    include_realm_default_subscriptions: bool,
    streams: Sequence[Stream] = [],
    user_groups: Sequence[NamedUserGroup] = [],
    welcome_message_custom_text: str | None = None,
) -> str:
    realm = referred_by.realm
    invite = MultiuseInvite(
        realm=realm,
        referred_by=referred_by,
        include_realm_default_subscriptions=include_realm_default_subscriptions,
        welcome_message_custom_text=welcome_message_custom_text,
    )
    if not _try_write_multiuse_invitation(invite, invited_as, streams, user_groups):
        # Match the routing of QuerySet.create() for the initial save.
        invite.save(force_insert=True, using=router.db_for_write(MultiuseInvite))
        if streams:
            invite.streams.set(streams)
        if user_groups:
            invite.groups.set(user_groups)
        invite.invited_as = invited_as
        invite.save()
    notify_invites_changed(referred_by.realm, changed_invite_referrer=referred_by)
    return create_confirmation_link(
        invite, Confirmation.MULTIUSE_INVITE, validity_in_minutes=invite_expires_in_minutes
    )


def _set_invitation_revoked(invitation: PreregistrationUser | MultiuseInvite) -> None:
    invitation.status = confirmation_settings.STATUS_REVOKED
    model = type(invitation)
    if (
        _write_revoked_invitation_status is not None
        and model in (PreregistrationUser, MultiuseInvite)
        and invitation.id is not None
        and not invitation._state.adding
        and not router.routers
        and not pre_save.has_listeners(model)
        and not post_save.has_listeners(model)
    ):
        database = router.db_for_write(model, instance=invitation)
        connection = connections[database]
        if (
            connection.vendor == "postgresql"
            and connection.in_atomic_block
            and invitation._state.db == database
        ):
            with (
                transaction.mark_for_rollback_on_error(using=database),
                connection.cursor() as cursor,
            ):
                updated = _write_revoked_invitation_status(
                    cursor, invitation.id, invitation.status, model is MultiuseInvite
                )
                if not updated:
                    raise DatabaseError("Save with update_fields did not affect any rows.")
            return

    invitation.save(update_fields=["status"])


def _record_invitation_revocation(
    realm: Realm,
    acting_user: UserProfile | None,
    confirmation: Confirmation,
    invitation_type: int,
    invitation_id: int,
) -> None:
    event_time = timezone_now()
    extra_data = {
        "confirmation_id": confirmation.id,
        "invitation_type": invitation_type,
        "invitation_object_id": invitation_id,
    }
    resolved_actor = unwrap_django_lazy_object(acting_user)
    actor = resolved_actor if type(resolved_actor) is UserProfile else None
    if (
        _write_invitation_revocation_audit is not None
        and is_exact_runtime_type(realm, Realm)
        and realm.id is not None
        and (acting_user is None or (actor is not None and actor.id is not None))
        and not router.routers
        and not any(
            signal.has_listeners(RealmAuditLog)
            for signal in (pre_init, post_init, pre_save, post_save)
        )
    ):
        database = router.db_for_write(RealmAuditLog)
        connection = connections[database]
        if (
            connection.vendor == "postgresql"
            and connection.in_atomic_block
            and realm._state.db == database
            and (actor is None or actor._state.db == database)
        ):
            with (
                transaction.mark_for_rollback_on_error(using=database),
                connection.cursor() as cursor,
            ):
                _write_invitation_revocation_audit(
                    cursor,
                    {
                        **extra_data,
                        "realm": realm.id,
                        "actor": actor.id if actor is not None else None,
                        "event_type": AuditLogEventType.INVITATION_REVOKED,
                        "event_time": event_time,
                    },
                )
            return

    RealmAuditLog.objects.create(
        realm=realm,
        event_type=AuditLogEventType.INVITATION_REVOKED,
        event_time=event_time,
        acting_user=acting_user,
        extra_data=extra_data,
    )


@transaction.atomic(durable=True)
def do_revoke_user_invite(
    prereg_user: PreregistrationUser, *, acting_user: UserProfile | None = None
) -> None:
    email = prereg_user.email
    realm = prereg_user.realm
    assert realm is not None

    _set_invitation_revoked(prereg_user)
    clear_scheduled_invitation_emails(email)

    confirmation = Confirmation.objects.get(
        type=Confirmation.INVITATION,
        content_type=ContentType.objects.get_for_model(PreregistrationUser),
        object_id=prereg_user.id,
    )
    # Defensive assert.
    assert confirmation.content_object == prereg_user

    _record_invitation_revocation(
        realm, acting_user, confirmation, Confirmation.INVITATION, prereg_user.id
    )

    notify_invites_changed(realm, changed_invite_referrer=prereg_user.referred_by)


@transaction.atomic(durable=True)
def do_revoke_multi_use_invite(
    multiuse_invite: MultiuseInvite, *, acting_user: UserProfile | None = None
) -> None:
    realm = multiuse_invite.referred_by.realm

    _set_invitation_revoked(multiuse_invite)

    confirmation = Confirmation.objects.get(
        type=Confirmation.MULTIUSE_INVITE,
        content_type=ContentType.objects.get_for_model(MultiuseInvite),
        object_id=multiuse_invite.id,
    )
    # Defensive assert.
    assert confirmation.content_object == multiuse_invite

    _record_invitation_revocation(
        realm, acting_user, confirmation, Confirmation.MULTIUSE_INVITE, multiuse_invite.id
    )

    notify_invites_changed(realm, changed_invite_referrer=multiuse_invite.referred_by)


def _record_invitation_send(realm: Realm, event_time: datetime) -> None:
    stat = COUNT_STATS["invites_sent::day"]
    if (
        _increment_invite_count is not None
        and is_exact_runtime_type(realm, Realm)
        and realm.id is not None
        and not router.routers
        and stat.data_collector.output_table is RealmCount
        and stat.frequency == CountStat.DAY
    ):
        # Match the default connection used by do_increment_logging_stat.
        connection = connections["default"]
        if (
            connection.vendor == "postgresql"
            and connection.in_atomic_block
            and realm._state.db == connection.alias
        ):
            end_time = ceiling_to_day(event_time)
            with connection.cursor() as cursor:
                _increment_invite_count(cursor, realm.id, stat.property, end_time)
            return

    do_increment_logging_stat(realm, stat, None, event_time)


@transaction.atomic(savepoint=False)
def do_send_user_invite_email(
    prereg_user: PreregistrationUser,
    *,
    confirmation: Confirmation | None = None,
    event_time: datetime | None = None,
    invite_expires_in_minutes: float | None = None,
) -> None:
    # Take a lock on the realm, so we can check for invitation limits without races
    realm_id = assert_is_not_none(prereg_user.realm_id)
    realm = Realm.objects.select_for_update(no_key=True).get(id=realm_id)
    check_invite_limit(realm, 1)
    referrer = assert_is_not_none(prereg_user.referred_by)

    if event_time is None:
        event_time = prereg_user.invited_at
    _record_invitation_send(realm, event_time)

    if confirmation is None:
        confirmation = prereg_user.confirmation.get()

    event = {
        "template_prefix": "zerver/emails/invitation",
        "to_emails": [prereg_user.email],
        "from_address": FromAddress.tokenized_no_reply_address(),
        "language": realm.default_language,
        "context": {
            "referrer_full_name": referrer.full_name,
            "referrer_email": referrer.delivery_email,
            "activate_url": confirmation_url_for(confirmation),
            "referrer_realm_name": realm.name,
            "corporate_enabled": settings.CORPORATE_ENABLED,
        },
        "remove_suppressed_destination": True,
        "realm_id": realm.id,
        "date": email_format_datetime(event_time),
    }
    queue_event_on_commit("email_senders", event)

    clear_scheduled_invitation_emails(prereg_user.email)
    if invite_expires_in_minutes is None and confirmation.expiry_date is not None:
        # Pull the remaining time from the confirmation object
        invite_expires_in_minutes = (confirmation.expiry_date - event_time).total_seconds() / 60

    if invite_expires_in_minutes is None or invite_expires_in_minutes < 4 * 24 * 60:
        # We do not queue reminder email for never expiring
        # invitations. This is probably a low importance bug; it
        # would likely be more natural to send a reminder after 7
        # days.
        return

    context = common_context(referrer)
    context.update(
        activate_url=confirmation_url_for(confirmation),
        referrer_name=referrer.full_name,
        referrer_email=referrer.delivery_email,
        referrer_realm_name=realm.name,
    )
    send_future_email(
        "zerver/emails/invitation_reminder",
        realm,
        to_emails=[prereg_user.email],
        from_address=FromAddress.tokenized_no_reply_placeholder,
        language=realm.default_language,
        context=context,
        delay=timedelta(minutes=invite_expires_in_minutes - (2 * 24 * 60)),
    )

from typing import Literal, cast

from django.conf import settings
from django.utils.translation import gettext as _

from zerver.lib.event_types import (
    BaseEvent,
    RecipientFieldForTypingEditChannelMessage,
    RecipientFieldForTypingEditDirectMessage,
    TypingEditMessageStartEvent,
    TypingEditMessageStopEvent,
    TypingPerson,
    TypingStartEvent,
    TypingStopEvent,
)
from zerver.lib.exceptions import JsonableError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.recipient_users import check_sender_can_access_recipients
from zerver.lib.stream_subscription import get_active_subscriptions_for_stream_id
from zerver.models import Realm, Stream, UserProfile
from zerver.models.users import get_user_by_id_in_realm_including_cross_realm
from zerver.tornado.django_api import send_event_rollback_unsafe

_compose_typing_event_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_COMPOSE_TYPING_EVENT", "PREPARED_COMPOSE_TYPING_EVENT_API"
)
_build_prepared_compose_typing_event = getattr(
    _compose_typing_event_backend, "build_prepared_compose_typing_event", None
)
_compose_typing_constructors = (TypingPerson, TypingStartEvent, TypingStopEvent)


def _build_compose_typing_event(
    operator: Literal["start", "stop"],
    sender: UserProfile,
    recipients: list[UserProfile],
    *,
    stream: Stream | None = None,
    topic: str | None = None,
) -> BaseEvent:
    native = _build_prepared_compose_typing_event
    if native is not None:
        return cast(
            BaseEvent,
            native(operator, sender, recipients, stream, topic, _compose_typing_constructors),
        )

    sender_person = TypingPerson(user_id=sender.id, email=sender.email)
    if stream is None:
        # The recipients in the body identify the direct message conversation.
        recipient_persons = [TypingPerson(user_id=p.id, email=p.email) for p in recipients]
        event = TypingStartEvent if operator == "start" else TypingStopEvent
        return event(message_type="direct", sender=sender_person, recipients=recipient_persons)
    event = TypingStartEvent if operator == "start" else TypingStopEvent
    return event(message_type="stream", sender=sender_person, stream_id=stream.id, topic=topic)


def do_send_typing_notification(
    realm: Realm,
    sender: UserProfile,
    recipient_user_profiles: list[UserProfile],
    operator: Literal["start", "stop"],
) -> None:
    event = _build_compose_typing_event(operator, sender, recipient_user_profiles)

    # Only deliver the notification to active user recipients
    user_ids_to_notify = [
        user.id
        for user in recipient_user_profiles
        if user.is_active and user.receives_typing_notifications
    ]

    send_event_rollback_unsafe(realm, event, user_ids_to_notify)


# check_send_typing_notification:
# Checks the typing notification and sends it
def check_send_typing_notification(
    sender: UserProfile, user_ids: list[int], operator: Literal["start", "stop"]
) -> None:
    realm = sender.realm

    if sender.id not in user_ids:
        user_ids.append(sender.id)

    # If any of the user_ids being sent in are invalid, we will
    # just reject the whole request, since a partial list of user_ids
    # can create confusion related to direct message groups. Plus it's
    # a good sign that a client is confused (or possibly even malicious)
    # if we get bad user_ids.
    user_profiles = []
    for user_id in user_ids:
        try:
            # We include cross-bot realms as possible recipients,
            # so that clients can know which direct message group
            # conversation is relevant here.
            user_profile = get_user_by_id_in_realm_including_cross_realm(user_id, sender.realm)
        except UserProfile.DoesNotExist:
            raise JsonableError(_("Invalid user ID {user_id}").format(user_id=user_id))
        user_profiles.append(user_profile)

    check_sender_can_access_recipients(sender, user_profiles)

    do_send_typing_notification(
        realm=realm,
        sender=sender,
        recipient_user_profiles=user_profiles,
        operator=operator,
    )


def do_send_stream_typing_notification(
    sender: UserProfile, operator: Literal["start", "stop"], stream: Stream, topic_name: str
) -> None:
    event = _build_compose_typing_event(operator, sender, [], stream=stream, topic=topic_name)

    subscriptions_query = get_active_subscriptions_for_stream_id(
        stream.id, include_deactivated_users=False
    )

    total_subscriptions = subscriptions_query.count()
    if total_subscriptions > settings.MAX_STREAM_SIZE_FOR_TYPING_NOTIFICATIONS:
        # TODO: Stream typing notifications are disabled in streams
        # with too many subscribers for performance reasons.
        return

    user_ids_to_notify = set(
        subscriptions_query.exclude(user_profile__long_term_idle=True)
        .exclude(user_profile__receives_typing_notifications=False)
        .values_list("user_profile_id", flat=True)
    )

    send_event_rollback_unsafe(sender.realm, event, user_ids_to_notify)


_edit_typing_event_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_EDIT_TYPING_EVENT", "PREPARED_EDIT_TYPING_EVENT_API"
)
_build_prepared_edit_typing_event = getattr(
    _edit_typing_event_backend, "build_prepared_edit_typing_event", None
)


def _build_edit_typing_event(
    operator: Literal["start", "stop"],
    sender_id: int,
    message_id: int,
    recipient: RecipientFieldForTypingEditChannelMessage | RecipientFieldForTypingEditDirectMessage,
) -> BaseEvent:
    native = _build_prepared_edit_typing_event
    if native is not None:
        return cast(
            BaseEvent,
            native(
                operator,
                sender_id,
                message_id,
                recipient,
                TypingEditMessageStartEvent,
                TypingEditMessageStopEvent,
            ),
        )

    if operator == "start":
        return TypingEditMessageStartEvent(
            sender_id=sender_id, message_id=message_id, recipient=recipient
        )
    return TypingEditMessageStopEvent(
        sender_id=sender_id, message_id=message_id, recipient=recipient
    )


def do_send_stream_message_edit_typing_notification(
    sender: UserProfile,
    channel_id: int,
    message_id: int,
    operator: Literal["start", "stop"],
    topic_name: str,
) -> None:
    recipient = RecipientFieldForTypingEditChannelMessage(
        type="channel", channel_id=channel_id, topic=topic_name
    )
    event = _build_edit_typing_event(operator, sender.id, message_id, recipient)

    subscriptions_query = get_active_subscriptions_for_stream_id(
        channel_id, include_deactivated_users=False
    )

    total_subscriptions = subscriptions_query.count()
    if total_subscriptions > settings.MAX_STREAM_SIZE_FOR_TYPING_NOTIFICATIONS:
        # TODO: Stream typing notifications are disabled in streams
        # with too many subscribers for performance reasons.
        return

    # We don't notify long_term_idle subscribers.
    user_ids_to_notify = set(
        subscriptions_query.exclude(user_profile__long_term_idle=True)
        .exclude(user_profile__receives_typing_notifications=False)
        .values_list("user_profile_id", flat=True)
    )

    send_event_rollback_unsafe(sender.realm, event, user_ids_to_notify)


def do_send_direct_message_edit_typing_notification(
    sender: UserProfile,
    user_ids: list[int],
    message_id: int,
    operator: Literal["start", "stop"],
) -> None:
    recipient_user_profiles = []
    for user_id in user_ids:
        user_profile = get_user_by_id_in_realm_including_cross_realm(user_id, sender.realm)
        recipient_user_profiles.append(user_profile)

    # Only deliver the notification to active user recipients
    user_ids_to_notify = [
        user.id
        for user in recipient_user_profiles
        if user.is_active and user.receives_typing_notifications
    ]

    recipient = RecipientFieldForTypingEditDirectMessage(type="direct", user_ids=user_ids_to_notify)
    event = _build_edit_typing_event(operator, sender.id, message_id, recipient)

    send_event_rollback_unsafe(sender.realm, event, user_ids_to_notify)

import os
import re
import sys
from collections import defaultdict
from collections.abc import Callable, Collection, Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import datetime, timedelta
from importlib import import_module
from typing import Any, Literal, TypedDict, cast

from django.conf import settings
from django.db import connection
from django.db.models import Exists, F, Max, OuterRef, QuerySet, Subquery, Sum
from django.utils.timezone import now as timezone_now
from django.utils.translation import gettext as _
from django_cte import CTE, with_cte

from analytics.lib.counts import COUNT_STATS
from analytics.models import RealmCount
from zerver.lib import native_onboarding_text, native_recent_conversations, native_unread_replay
from zerver.lib import native_topic_text as native_topic_text
from zerver.lib.cache import generic_bulk_cached_fetch, to_dict_cache_key_id
from zerver.lib.display_recipient import get_display_recipient_by_id
from zerver.lib.event_types import MessageDetails
from zerver.lib.exceptions import JsonableError, MissingAuthenticationError
from zerver.lib.markdown import MessageRenderingResult
from zerver.lib.mention import MentionData, sender_can_mention_group, silent_mention_syntax_for_user
from zerver.lib.message_cache import MessageDict, extract_message_dict, stringify_message_dict
from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.lib.native_unread import aggregate as native_aggregate_unread
from zerver.lib.native_unread import format_details as native_format_unread_details
from zerver.lib.partial import partial
from zerver.lib.request import RequestVariableConversionError
from zerver.lib.stream_subscription import (
    get_active_subscriptions_for_stream_id,
    get_stream_subscriptions_for_user,
    get_subscribed_stream_recipient_ids_for_user,
    num_subscribers_for_stream_id,
)
from zerver.lib.streams import (
    can_access_stream_history,
    get_web_public_streams_queryset,
    is_user_in_groups_granting_content_access,
)
from zerver.lib.topic import (
    MESSAGE__TOPIC,
    RESOLVED_TOPIC_PREFIX,
    TOPIC_NAME,
    maybe_rename_general_chat_to_empty_topic,
    messages_for_topic,
)
from zerver.lib.types import FormattedEditHistoryEvent, UserDisplayRecipient
from zerver.lib.user_groups import UserGroupMembershipDetails, get_recursive_membership_groups
from zerver.lib.user_topics import build_get_topic_visibility_policy, get_topic_visibility_policy
from zerver.lib.users import get_inaccessible_user_ids
from zerver.models import (
    Message,
    NamedUserGroup,
    Realm,
    Recipient,
    Stream,
    Subscription,
    UserMessage,
    UserProfile,
    UserTopic,
)
from zerver.models.constants import MAX_TOPIC_NAME_LENGTH as MAX_TOPIC_NAME_LENGTH
from zerver.models.messages import get_usermessage_by_message_id
from zerver.models.realms import MessageEditHistoryVisibilityPolicyEnum
from zerver.models.recipients import DirectMessageGroup


class MessageDetailsDict(TypedDict, total=False):
    type: Literal["private", "stream"]
    mentioned: bool
    user_ids: list[int]
    stream_id: int
    topic: str
    unmuted_stream_msg: bool


class RawUnreadStreamDict(TypedDict):
    stream_id: int
    topic: str


class RawUnreadDirectMessageDict(TypedDict):
    other_user_id: int


class RawUnreadDirectMessageGroupDict(TypedDict):
    user_ids_string: str


class RawUnreadMessagesResult(TypedDict):
    pm_dict: dict[int, RawUnreadDirectMessageDict]
    stream_dict: dict[int, RawUnreadStreamDict]
    huddle_dict: dict[int, RawUnreadDirectMessageGroupDict]
    mentions: set[int]
    muted_stream_ids: set[int]
    unmuted_stream_msgs: set[int]
    old_unreads_missing: bool


class UnreadStreamInfo(TypedDict):
    stream_id: int
    topic: str
    unread_message_ids: list[int]


class UnreadDirectMessageInfo(TypedDict):
    other_user_id: int
    # Deprecated and misleading synonym for other_user_id
    sender_id: int
    unread_message_ids: list[int]


class UnreadDirectMessageGroupInfo(TypedDict):
    user_ids_string: str
    unread_message_ids: list[int]


class UnreadMessagesResult(TypedDict):
    pms: list[UnreadDirectMessageInfo]
    streams: list[UnreadStreamInfo]
    huddles: list[UnreadDirectMessageGroupInfo]
    mentions: list[int]
    count: int
    old_unreads_missing: bool


@dataclass
class SendMessageRequest:
    message: Message
    rendering_result: MessageRenderingResult
    stream: Stream | None
    sender_muted_stream: bool | None
    # Whether the sender may see the channel's name; controls whether the
    # POST /messages response URL includes the channel name or only its
    # ID. Always False for direct messages, where there is no channel.
    sender_has_channel_metadata_access: bool
    local_id: str | None
    sender_queue_id: str | None
    realm: Realm
    mention_data: MentionData
    mentioned_user_groups_map: dict[int, int]
    active_user_ids: set[int]
    online_push_user_ids: set[int]
    dm_mention_push_disabled_user_ids: set[int]
    dm_mention_email_disabled_user_ids: set[int]
    stream_push_user_ids: set[int]
    stream_email_user_ids: set[int]
    # IDs of users who have followed the topic the message is being sent to,
    # and have the followed topic push notifications setting ON.
    followed_topic_push_user_ids: set[int]
    # IDs of users who have followed the topic the message is being sent to,
    # and have the followed topic email notifications setting ON.
    followed_topic_email_user_ids: set[int]
    muted_sender_user_ids: set[int]
    um_eligible_user_ids: set[int]
    long_term_idle_user_ids: set[int]
    default_bot_user_ids: set[int]
    message_triggered_bot_tuples: list[tuple[int, int]]
    all_bot_user_ids: set[int]
    push_device_registered_user_ids: set[int]
    # IDs of topic participants who should be notified of topic wildcard mention.
    # The 'user_allows_notifications_in_StreamTopic' with 'wildcard_mentions_notify'
    # setting ON should return True.
    # A user_id can exist in either or both of the 'topic_wildcard_mention_user_ids'
    # and 'topic_wildcard_mention_in_followed_topic_user_ids' sets.
    topic_wildcard_mention_user_ids: set[int]
    # IDs of users subscribed to the stream who should be notified of
    # stream wildcard mention.
    # The 'user_allows_notifications_in_StreamTopic' with 'wildcard_mentions_notify'
    # setting ON should return True.
    # A user_id can exist in either or both of the 'stream_wildcard_mention_user_ids'
    # and 'stream_wildcard_mention_in_followed_topic_user_ids' sets.
    stream_wildcard_mention_user_ids: set[int]
    # IDs of topic participants who have followed the topic the message
    # (having topic wildcard) is being sent to, and have the
    # 'followed_topic_wildcard_mentions_notify' setting ON.
    topic_wildcard_mention_in_followed_topic_user_ids: set[int]
    # IDs of users who have followed the topic the message
    # (having stream wildcard) is being sent to, and have the
    # 'followed_topic_wildcard_mentions_notify' setting ON.
    stream_wildcard_mention_in_followed_topic_user_ids: set[int]
    # A topic participant is anyone who either sent or reacted to messages in the topic.
    topic_participant_user_ids: set[int]
    links_for_embed: set[str]
    widget_content: dict[str, Any] | None
    submessages: list[dict[str, Any]] = field(default_factory=list)
    deliver_at: datetime | None = None
    delivery_type: str | None = None
    limit_unread_user_ids: set[int] | None = None
    message_triggered_bot_queue_events: dict[str, list[dict[str, Any]]] | None = None
    disable_external_notifications: bool = False
    automatic_new_visibility_policy: int | None = None
    recipients_for_user_creation_events: dict[UserProfile, set[int]] | None = None
    # None for a channel message or for caller that bypass check_message.
    dm_involved_user_ids: set[int] | None = None
    reminder_target_message_id: int | None = None
    reminder_note: str | None = None
    # Computed during do_send_messages, for the POST /messages response.
    message_url: str | None = None
    message_link: str | None = None


@dataclass
class OnlyMessageFields:
    select_related: list[str]
    fields: list[str]


# We won't try to fetch more unread message IDs from the database than
# this limit.  The limit is super high, in large part because it means
# client-side code mostly doesn't need to think about the case that a
# user has more older unread messages that were cut off.
MAX_UNREAD_MESSAGES = 50000

_rust_message_body = (
    import_module("_zulip_backend") if os.environ.get("ZULIP_RUST_MESSAGE_BODY") == "1" else None
)

try:
    _rust_import_body = (
        import_module("_zulip_backend") if os.environ.get("ZULIP_RUST_IMPORT_BODY") == "1" else None
    )
except ModuleNotFoundError as error:
    if error.name != "_zulip_backend":
        raise
    _rust_import_body = None


_rust_exact_message_body = load_native_contract(
    "ZULIP_RUST_EXACT_MESSAGE_BODY", "EXACT_MESSAGE_BODY_API"
)
_rust_exact_import_body = load_native_contract(
    "ZULIP_RUST_IMPORT_BODY_TEXT", "IMPORT_BODY_TEXT_API"
)
_rust_display_mentions = load_native_contract("ZULIP_RUST_DISPLAY_MENTIONS", "DISPLAY_MENTION_API")


_rust_content_truncation = load_native_contract(
    "ZULIP_RUST_PREPARED_CONTENT_TRUNCATION", "PREPARED_CONTENT_TRUNCATION_API"
)
_rust_display_mention_text = load_native_contract(
    "ZULIP_RUST_DISPLAY_MENTION_TEXT", "REPORT_HEADING_API"
)
_format_display_mention_text = getattr(
    _rust_display_mention_text, "format_prepared_report_heading", None
)


def truncate_content(content: str, max_length: int, truncation_message: str) -> str:
    native = getattr(_rust_content_truncation, "truncate_prepared_content", None)
    if callable(native):
        result = cast("str | None", native(content, max_length, truncation_message))
        if result is not None:
            return result
    if len(content) > max_length:
        content = content[: max_length - len(truncation_message)] + truncation_message
    return content


_reference_message_truncate = truncate_content


def normalize_body(body: str) -> str:
    max_length = settings.MAX_MESSAGE_LENGTH
    result: tuple[str | None, Literal["empty", "null_byte"] | None] | None = None
    if _rust_message_body is not None and 0 <= max_length <= sys.maxsize:
        result = cast(
            tuple[str | None, Literal["empty", "null_byte"] | None] | None,
            _rust_message_body.normalize_message_body(body, max_length),
        )
    elif (
        _rust_message_body is None
        and _rust_exact_message_body is not None
        and type(body) is str
        and type(max_length) is int
        and truncate_content is _reference_message_truncate
    ):
        normalize = getattr(_rust_exact_message_body, "normalize_exact_message_body", None)
        if normalize is not None:
            result = normalize(body, max_length)

    if result is not None:
        normalized, error = result
        if error == "empty":
            raise JsonableError(_("Message must not be empty"))
        if error == "null_byte":
            raise JsonableError(_("Message must not contain null bytes"))
        assert normalized is not None
        return normalized

    body = body.rstrip().lstrip("\n")
    if len(body) == 0:
        raise JsonableError(_("Message must not be empty"))
    if "\x00" in body:
        raise JsonableError(_("Message must not contain null bytes"))
    return truncate_content(body, max_length, "\n[message truncated]")


_original_import_re_sub = re.sub
_original_import_truncate_content = truncate_content


def normalize_body_for_import(body: str) -> str:
    normalize_exact = getattr(
        _rust_exact_import_body, "normalize_exact_imported_message_body", None
    )
    if (
        normalize_exact is not None
        and type(body) is str
        and re.sub is _original_import_re_sub
        and truncate_content is _original_import_truncate_content
    ):
        normalized = normalize_exact(body, settings.MAX_MESSAGE_LENGTH)
        if normalized is not None:
            return cast(str, normalized)

    if _rust_import_body is not None:
        normalize_native = getattr(_rust_import_body, "normalize_imported_message_body", None)
        if callable(normalize_native):
            result = cast("str | None", normalize_native(body, settings.MAX_MESSAGE_LENGTH))
            if result is not None:
                return result

    if "\x00" in body:
        body = re.sub(r"\x00", "", body)
    return truncate_content(body, settings.MAX_MESSAGE_LENGTH, "\n[message truncated]")


TOPIC_TRUNCATION_MESSAGE = "..."


def truncate_topic(topic_name: str) -> str:
    truncate_native = native_topic_text.truncate_topic_title
    if (
        truncate_native is not None
        and type(MAX_TOPIC_NAME_LENGTH) is int
        and type(TOPIC_TRUNCATION_MESSAGE) is str
        and TOPIC_TRUNCATION_MESSAGE == "..."
    ):
        result = truncate_native(topic_name, MAX_TOPIC_NAME_LENGTH)
        if result is not None:
            return result
    return truncate_content(topic_name, MAX_TOPIC_NAME_LENGTH, TOPIC_TRUNCATION_MESSAGE)


# Allowlist of edit-history fields exposed when a realm restricts
# visibility to message moves. Each field is copied only if present,
# since visible_edit_history_for_message is called both with
# FormattedEditHistoryEvent values (from the message edit history
# endpoint) and with raw EditHistoryEvent values from the database (in
# the message fetching code path); the latter only has topic/stream
# when those fields changed in the event.
ALLOWED_MOVE_KEYS: tuple[
    Literal["timestamp", "user_id", "topic", "prev_topic", "stream", "prev_stream"], ...
] = ("timestamp", "user_id", "topic", "prev_topic", "stream", "prev_stream")


def visible_edit_history_for_message(
    message_edit_history_visibility_policy: int,
    edit_history: list[FormattedEditHistoryEvent],
) -> list[FormattedEditHistoryEvent]:
    # Makes sure that we send message edit history to clients
    # in realms as per `message_edit_history_visibility_policy`.
    if message_edit_history_visibility_policy == MessageEditHistoryVisibilityPolicyEnum.all.value:
        return edit_history

    visible_edit_history: list[FormattedEditHistoryEvent] = []
    for edit_history_event in edit_history:
        if (
            "prev_content" in edit_history_event
            and "prev_topic" not in edit_history_event
            and "prev_stream" not in edit_history_event
        ):
            continue
        entry: FormattedEditHistoryEvent = {}
        for key in ALLOWED_MOVE_KEYS:
            if key in edit_history_event:
                entry[key] = edit_history_event[key]
        visible_edit_history.append(entry)

    return visible_edit_history


# This is similar to what we do in build_message_edit_request in
# zerver/actions/message_edit.py, but since we don't have the
# pre-truncation topic name in the message edit history object,
# the logic for the topic resolved case is different here.
def topic_resolve_toggled(topic: str, prev_topic: str) -> bool:
    classify = native_topic_text.prepared_topic_resolution_toggled
    if (
        classify is not None
        and type(RESOLVED_TOPIC_PREFIX) is str
        and RESOLVED_TOPIC_PREFIX == "✔ "
        and type(TOPIC_TRUNCATION_MESSAGE) is str
        and TOPIC_TRUNCATION_MESSAGE == "..."
        and type(MAX_TOPIC_NAME_LENGTH) is int
    ):
        result = classify(topic, prev_topic, MAX_TOPIC_NAME_LENGTH)
        if result is not None:
            return result

    resolved_prefix_len = len(RESOLVED_TOPIC_PREFIX)
    truncation_len = len(TOPIC_TRUNCATION_MESSAGE)
    # Topic unresolved
    if prev_topic.startswith(RESOLVED_TOPIC_PREFIX) and not topic.startswith(RESOLVED_TOPIC_PREFIX):
        return prev_topic[resolved_prefix_len:] == topic

    # Topic resolved
    if topic.startswith(RESOLVED_TOPIC_PREFIX) and not prev_topic.startswith(RESOLVED_TOPIC_PREFIX):
        if len(prev_topic) <= MAX_TOPIC_NAME_LENGTH - resolved_prefix_len:
            # When the topic was resolved, it was not truncated,
            # so we remove the resolved prefix and compare.
            return topic[resolved_prefix_len:] == prev_topic
        if topic.endswith(TOPIC_TRUNCATION_MESSAGE):
            # When the topic was resolved, it was likely truncated,
            # so we confirm the previous topic starts with the topic
            # without the resolved prefix and truncation message.
            topic_without_resolved_prefix_and_truncation_message = topic[
                resolved_prefix_len:-truncation_len
            ]
            return prev_topic.startswith(topic_without_resolved_prefix_and_truncation_message)

    return False


_rust_message_edit_timestamps = load_native_contract(
    "ZULIP_RUST_PREPARED_MESSAGE_EDIT_TIMESTAMPS", "PREPARED_MESSAGE_EDIT_TIMESTAMPS_API"
)
_prepared_message_edit_timestamps = getattr(
    _rust_message_edit_timestamps, "prepared_message_edit_timestamps", None
)


def _message_edit_timestamps(edit_history: list[FormattedEditHistoryEvent]) -> tuple[int, int]:
    if _prepared_message_edit_timestamps is not None:
        return _prepared_message_edit_timestamps(
            edit_history,
            # Resolve after looking up the existing topic fields.
            lambda current, previous: topic_resolve_toggled(current, previous),  # noqa: PLW0108
        )
    last_moved_timestamp = 0
    last_edit_timestamp = 0
    for item in edit_history:
        if "prev_stream" in item:
            last_moved_timestamp = max(last_moved_timestamp, item["timestamp"])
        elif "prev_topic" in item and not topic_resolve_toggled(item["topic"], item["prev_topic"]):
            last_moved_timestamp = max(last_moved_timestamp, item["timestamp"])
        if "prev_content" in item:
            last_edit_timestamp = max(last_edit_timestamp, item["timestamp"])
    return last_moved_timestamp, last_edit_timestamp


_native_message_display_fields = load_native_contract(
    "ZULIP_RUST_PREPARED_MESSAGE_DISPLAY_FIELDS", "PREPARED_MESSAGE_DISPLAY_FIELDS_API"
)
_apply_prepared_message_display_fields = getattr(
    _native_message_display_fields, "apply_prepared_message_display_fields", None
)


def _apply_message_display_fields(
    message: dict[str, Any],
    flags: list[str],
    search_fields: dict[int, dict[str, str]],
    message_id: int,
) -> None:
    # Keep the older mobile-client flag alongside the specific newer flags.
    if (
        _apply_prepared_message_display_fields is not None
        and is_exact_runtime_type(message, dict)
        and is_exact_runtime_type(search_fields, dict)
        and is_exact_runtime_type(flags, list)
    ):
        _apply_prepared_message_display_fields(message, flags, search_fields, message_id)
        return
    if "stream_wildcard_mentioned" in flags or "topic_wildcard_mentioned" in flags:
        flags.append("wildcard_mentioned")
    message.update(flags=flags)
    if message_id in search_fields:
        message.update(search_fields[message_id])


def messages_for_ids(
    message_ids: list[int],
    user_message_flags: dict[int, list[str]],
    search_fields: dict[int, dict[str, str]],
    apply_markdown: bool,
    client_gravatar: bool,
    allow_empty_topic_name: bool,
    message_edit_history_visibility_policy: int,
    user_profile: UserProfile | None,
    realm: Realm,
    *,
    plain_reply_links: bool = False,
) -> list[dict[str, Any]]:
    id_fetcher = lambda row: row["id"]

    message_dicts = generic_bulk_cached_fetch(
        to_dict_cache_key_id,
        MessageDict.ids_to_dict,
        message_ids,
        id_fetcher=id_fetcher,
        cache_transformer=lambda obj: obj,
        extractor=extract_message_dict,
        setter=stringify_message_dict,
        pickled_tupled=False,
    )

    message_list: list[dict[str, Any]] = []

    sender_ids = [message_dicts[message_id]["sender_id"] for message_id in message_ids]
    inaccessible_sender_ids = get_inaccessible_user_ids(sender_ids, user_profile)

    for message_id in message_ids:
        msg_dict = message_dicts[message_id]
        flags = user_message_flags[message_id]
        _apply_message_display_fields(msg_dict, flags, search_fields, message_id)
        if "edit_history" in msg_dict:
            # In addition to computing last_moved_timestamp, we recompute
            # last_edit_timestamp, because the logic powering the database
            # field updates it on moves as well, and we'd like to show the
            # correct value for messages that had only been moved.
            last_moved_timestamp, last_edit_timestamp = _message_edit_timestamps(
                msg_dict["edit_history"]
            )
            if last_moved_timestamp != 0:
                msg_dict["last_moved_timestamp"] = last_moved_timestamp
            if last_edit_timestamp != 0:
                msg_dict["last_edit_timestamp"] = last_edit_timestamp
            else:
                # Remove it if it was already present.
                msg_dict.pop("last_edit_timestamp", None)

            if (
                message_edit_history_visibility_policy
                == MessageEditHistoryVisibilityPolicyEnum.none.value
            ):
                del msg_dict["edit_history"]
            else:
                visible_edit_history = visible_edit_history_for_message(
                    message_edit_history_visibility_policy, msg_dict["edit_history"]
                )
                msg_dict["edit_history"] = visible_edit_history

        msg_dict["can_access_sender"] = msg_dict["sender_id"] not in inaccessible_sender_ids
        message_list.append(msg_dict)

    MessageDict.post_process_dicts(
        message_list,
        apply_markdown=apply_markdown,
        client_gravatar=client_gravatar,
        allow_empty_topic_name=allow_empty_topic_name,
        realm=realm,
        plain_reply_links=plain_reply_links,
    )

    return message_list


def access_message(
    user_profile: UserProfile,
    message_id: int,
    lock_message: bool = False,
    *,
    is_modifying_message: bool,
    fetch_edit_history: bool = False,
    use_rust_for_read_access: bool = False,
) -> Message:
    """You can access a message by ID in our APIs that either:
    (1) You received or have previously accessed via starring
        (aka have a UserMessage row for).
    (2) Was sent to a public stream in your realm.

    We produce consistent, boring error messages to avoid leaking any
    information from a security perspective.

    The lock_message parameter should be passed by callers that are
    planning to modify the Message object. This will use the SQL
    `SELECT FOR UPDATE` feature to ensure that other processes cannot
    delete the message during the current transaction, which is
    important to prevent rare race conditions. Callers must only
    pass lock_message when inside a @transaction.atomic block.

    The message's edit history can be large, so it is only fetched
    if fetch_edit_history is passed; otherwise, accessing it will
    cause an additional query.
    """
    try:
        base_query = Message.objects.select_related(*Message.DEFAULT_SELECT_RELATED)
        if not fetch_edit_history:
            base_query = base_query.defer("edit_history")
        if lock_message:
            # We want to lock only the `Message` row, and not the related fields
            # because the `Message` row only has a possibility of races.
            # This is used in the message deletion codepath, so we need no_key=False
            # to acquire a FOR UPDATE lock.
            # TODO: We can easily change the lock_message argument to instead take an enum
            # for caller to specify whether no_key=False or True should be used.
            base_query = base_query.select_for_update(of=("self",), no_key=False)
        message = base_query.get(id=message_id)
    except Message.DoesNotExist:
        raise JsonableError(_("Invalid message(s)"))

    def has_user_message() -> bool:
        if use_rust_for_read_access:
            with connection.cursor() as cursor:
                return import_module("_zulip_backend").reminder_user_message_exists(
                    cursor, user_profile.id, message_id
                )
        return UserMessage.objects.filter(user_profile=user_profile, message_id=message_id).exists()

    user_group_membership_details = UserGroupMembershipDetails(user_recursive_group_ids=None)
    if has_message_access(
        user_profile,
        message,
        has_user_message=has_user_message,
        user_group_membership_details=user_group_membership_details,
        is_modifying_message=is_modifying_message,
        use_rust_for_read_access=use_rust_for_read_access,
    ):
        return message
    raise JsonableError(_("Invalid message(s)"))


def access_message_and_usermessage(
    user_profile: UserProfile,
    message_id: int,
    lock_message: bool = False,
    *,
    is_modifying_message: bool,
    # Fetches only specified fields from Message and related models.
    # Use for performance-critical paths.
    only_message_fields: OnlyMessageFields | None = None,
    fetch_edit_history: bool = False,
) -> tuple[Message, UserMessage | None]:
    """As access_message, but also returns the usermessage, if any."""
    try:
        if only_message_fields is None:
            base_query = Message.objects.select_related(*Message.DEFAULT_SELECT_RELATED)
            if not fetch_edit_history:
                base_query = base_query.defer("edit_history")
        else:
            assert not fetch_edit_history
            base_query = Message.objects.select_related(*only_message_fields.select_related).only(
                *only_message_fields.fields
            )
        if lock_message:
            # We want to lock only the `Message` row, and not the related fields
            # because the `Message` row only has a possibility of races.
            # This isn't used in any message deletion codepaths, so we can use
            # no_key=True.
            base_query = base_query.select_for_update(of=("self",), no_key=True)
        message = base_query.get(id=message_id)
    except Message.DoesNotExist:
        raise JsonableError(_("Invalid message(s)"))

    user_message = get_usermessage_by_message_id(user_profile, message_id)
    has_user_message = lambda: user_message is not None

    user_group_membership_details = UserGroupMembershipDetails(user_recursive_group_ids=None)
    if has_message_access(
        user_profile,
        message,
        has_user_message=has_user_message,
        user_group_membership_details=user_group_membership_details,
        is_modifying_message=is_modifying_message,
    ):
        return (message, user_message)
    raise JsonableError(_("Invalid message(s)"))


def access_web_public_message(
    realm: Realm,
    message_id: int,
) -> Message:
    """Access control method for unauthenticated requests interacting
    with a message in web-public streams.
    """

    # We throw a MissingAuthenticationError for all errors in this
    # code path, to avoid potentially leaking information on whether a
    # message with the provided ID exists on the server if the client
    # shouldn't have access to it.
    if not realm.web_public_streams_enabled():
        raise MissingAuthenticationError

    try:
        message = Message.objects.select_related(*Message.DEFAULT_SELECT_RELATED).get(id=message_id)
    except Message.DoesNotExist:
        raise MissingAuthenticationError

    if not message.is_channel_message:
        raise MissingAuthenticationError

    queryset = get_web_public_streams_queryset(realm)
    try:
        stream = queryset.get(id=message.recipient.type_id)
    except Stream.DoesNotExist:
        raise MissingAuthenticationError

    # These should all have been enforced by the code in
    # get_web_public_streams_queryset
    assert stream.is_web_public
    assert not stream.invite_only
    assert stream.history_public_to_subscribers

    # Now that we've confirmed this message was sent to the target
    # web-public stream, we can return it as having been successfully
    # accessed.
    return message


def has_channel_content_access_helper(
    stream: Stream,
    user_profile: UserProfile,
    user_group_membership_details: UserGroupMembershipDetails,
    *,
    is_subscribed: bool | None,
) -> bool:
    """
    Checks whether a user has content access to a channel specifically
    via being subscribed or group membership.

    Does not consider the implicit permissions associated with web-public
    or public channels; callers are responsible for that.

    This logic is mirrored in zerver.lib.narrow.get_base_query_for_search.
    """
    if is_subscribed is None:
        assert stream.recipient_id is not None
        is_user_subscribed = Subscription.objects.filter(
            user_profile=user_profile, active=True, recipient_id=stream.recipient_id
        ).exists()
    else:
        is_user_subscribed = is_subscribed

    if is_user_subscribed:
        return True

    if user_profile.is_guest:
        # All existing groups granting content access have allow_everyone_group=False.
        #
        # TODO: is_user_in_groups_granting_content_access needs to
        # accept at least `is_guest`, and maybe just the user, when we
        # have groups granting content access with
        # allow_everyone_group=True.
        return False

    if user_group_membership_details.user_recursive_group_ids is None:
        user_group_membership_details.user_recursive_group_ids = set(
            get_recursive_membership_groups(user_profile).values_list("id", flat=True)
        )

    return is_user_in_groups_granting_content_access(
        stream, user_group_membership_details.user_recursive_group_ids
    )


def has_message_access(
    user_profile: UserProfile,
    message: Message,
    *,
    has_user_message: Callable[[], bool],
    stream: Stream | None = None,
    is_subscribed: bool | None = None,
    user_group_membership_details: UserGroupMembershipDetails,
    is_modifying_message: bool,
    use_rust_for_read_access: bool = False,
) -> bool:
    """
    Returns whether a user has access to a given message.

    * The user_message parameter must be provided if the user has a UserMessage
      row for the target message.
    * The optional stream parameter is validated; is_subscribed is not.
    """

    if message.recipient.type != Recipient.STREAM:
        # You can only access direct messages you received
        return has_user_message()

    if stream is None:
        stream = Stream.objects.get(id=message.recipient.type_id)
    else:
        assert stream.recipient_id == message.recipient_id

    if stream.realm_id != user_profile.realm_id:
        # You can't access public stream messages in other realms
        return False

    if is_modifying_message and stream.deactivated:
        # You can't access messages in deactivated streams
        return False

    if stream.is_public() and user_profile.can_access_public_streams():
        return True

    if use_rust_for_read_access:
        assert not is_modifying_message and is_subscribed is None
        assert stream.recipient_id is not None
        required_message_id = None if stream.is_history_public_to_subscribers() else message.id
        with connection.cursor() as cursor:
            return import_module("_zulip_backend").reminder_restricted_channel_access(
                cursor,
                user_profile.id,
                user_profile.is_guest,
                stream.recipient_id,
                stream.can_subscribe_group_id,
                stream.can_add_subscribers_group_id,
                required_message_id,
            )

    if not stream.is_history_public_to_subscribers():
        # Unless history is public to subscribers, you need to both:
        # (1) Have directly received the message.
        # AND
        # (2) Be subscribed to the stream.
        return has_user_message() and has_channel_content_access_helper(
            stream, user_profile, user_group_membership_details, is_subscribed=is_subscribed
        )

    # is_history_public_to_subscribers, so check if you're subscribed
    return has_channel_content_access_helper(
        stream, user_profile, user_group_membership_details, is_subscribed=is_subscribed
    )


def event_recipient_ids_for_action_on_messages(
    message_ids: list[int],
    is_channel_message: bool,
    *,
    channel: Stream | None = None,
    exclude_long_term_idle_users: bool = True,
) -> set[int]:
    """Returns IDs of users who should receive events when an action
    (delete, react, etc) is performed on given set of messages, which
    are expected to all be in a single conversation.

    is_channel_message needs to be passed from the caller to inform about
    whether we're processing channel or private messages without having
    to do any work to determine it here in this function.
    This is independent from the "channel" optional kwarg, in which the caller
    may pass the relevant channel, but doesn't have to.
    If needed, the channel will be fetched inside this function.

    This function aligns with the 'has_message_access' above to ensure
    that events reach only those users who have access to the messages.

    Notably, for performance reasons, we do not send live-update
    events to everyone who could potentially have a cached copy of a
    message because they fetched messages in a public channel to which
    they are not subscribed. Such events are limited to those messages
    where the user has a UserMessage row (including `historical` rows).
    """
    assert len(message_ids) > 0

    def get_user_ids_having_usermessage_row_for_messages(message_ids: list[int]) -> set[int]:
        """Returns the IDs of users who actually received the messages."""
        usermessages = UserMessage.objects.filter(message_id__in=message_ids)
        if exclude_long_term_idle_users:
            usermessages = usermessages.exclude(user_profile__long_term_idle=True)
        return set(usermessages.values_list("user_profile_id", flat=True))

    if not is_channel_message:
        # For DM, event is sent to users who actually received the message.
        return get_user_ids_having_usermessage_row_for_messages(message_ids)

    if channel is None:
        sample_message_id = message_ids[0]
        channel = Stream.objects.get(
            recipient_id=Subquery(
                Message.objects.filter(id=sample_message_id).values("recipient_id")[:1]
            )
        )

    subscriptions = get_active_subscriptions_for_stream_id(
        channel.id, include_deactivated_users=False
    )
    if exclude_long_term_idle_users:
        subscriptions = subscriptions.exclude(user_profile__long_term_idle=True)
    subscriber_ids = set(subscriptions.values_list("user_profile_id", flat=True))

    if not channel.is_history_public_to_subscribers():
        # For protected history, only users who are subscribed and
        # received the original message are notified.
        assert not channel.is_public()
        user_ids_with_usermessage_row = get_user_ids_having_usermessage_row_for_messages(
            message_ids
        )
        return user_ids_with_usermessage_row & subscriber_ids

    if not channel.is_public():
        # For private channel with shared history, the set of
        # users with access is exactly the subscribers.
        return subscriber_ids

    # The remaining case is public channels with public history. Events are sent to:
    # 1. Current channel subscribers
    # 2. Unsubscribed users having usermessage row & channel access.
    #    * Users who never subscribed but starred or reacted on messages
    #      (usermessages with historical flag exists for such cases).
    #    * Users who were initially subscribed and later unsubscribed
    #      (usermessages exist for messages they received while subscribed).
    usermessage_rows = UserMessage.objects.filter(message_id__in=message_ids).exclude(
        # Excluding guests here implements can_access_public_channels.
        user_profile__role=UserProfile.ROLE_GUEST
    )
    if exclude_long_term_idle_users:
        usermessage_rows = usermessage_rows.exclude(user_profile__long_term_idle=True)
    user_ids_with_usermessage_row_and_channel_access = set(
        usermessage_rows.values_list("user_profile_id", flat=True)
    )
    return user_ids_with_usermessage_row_and_channel_access | subscriber_ids


def bulk_access_messages(
    user_profile: UserProfile,
    messages: Collection[Message] | QuerySet[Message],
    *,
    stream: Stream | None = None,
    is_modifying_message: bool,
) -> list[Message]:
    """This function does the full has_message_access check for each
    message.  If stream is provided, it is used to avoid unnecessary
    database queries, and will use exactly 2 bulk queries instead.

    Throws AssertionError if stream is passed and any of the messages
    were not sent to that stream.

    """
    filtered_messages = []

    user_message_set = set(
        get_messages_with_usermessage_rows_for_user(
            user_profile.id, [message.id for message in messages]
        )
    )

    if stream is None:
        streams = {
            stream.recipient_id: stream
            for stream in Stream.objects.filter(
                id__in={
                    message.recipient.type_id
                    for message in messages
                    if message.recipient.type == Recipient.STREAM
                }
            )
        }

    subscribed_recipient_ids = set(get_subscribed_stream_recipient_ids_for_user(user_profile))

    user_group_membership_details = UserGroupMembershipDetails(user_recursive_group_ids=None)
    for message in messages:
        is_subscribed = message.recipient_id in subscribed_recipient_ids
        if has_message_access(
            user_profile,
            message,
            has_user_message=partial(lambda m: m.id in user_message_set, message),
            stream=streams.get(message.recipient_id) if stream is None else stream,
            is_subscribed=is_subscribed,
            user_group_membership_details=user_group_membership_details,
            is_modifying_message=is_modifying_message,
        ):
            filtered_messages.append(message)
    return filtered_messages


def bulk_access_stream_messages_query(
    user_profile: UserProfile, messages: QuerySet[Message], stream: Stream
) -> QuerySet[Message]:
    """This function mirrors bulk_access_messages, above, but applies the
    limits to a QuerySet and returns a new QuerySet which only
    contains messages in the given stream which the user can access.
    Note that this only works with streams.  It may return an empty
    QuerySet if the user has access to no messages (for instance, for
    a private stream which the user is not subscribed to).

    This logic is mirrored in zerver.lib.narrow.get_base_query_for_search.
    """

    assert stream.recipient_id is not None
    messages = messages.filter(realm_id=user_profile.realm_id, recipient_id=stream.recipient_id)

    if stream.is_public() and user_profile.can_access_public_streams():
        return messages

    user_group_membership_details = UserGroupMembershipDetails(user_recursive_group_ids=None)
    has_content_access = has_channel_content_access_helper(
        stream, user_profile, user_group_membership_details, is_subscribed=None
    )

    if not has_content_access:
        return Message.objects.none()
    if not stream.is_history_public_to_subscribers():
        messages = messages.alias(
            has_usermessage=Exists(
                UserMessage.objects.filter(
                    user_profile_id=user_profile.id, message_id=OuterRef("id")
                )
            )
        ).filter(has_usermessage=True)
    return messages


def get_messages_with_usermessage_rows_for_user(
    user_profile_id: int, message_ids: Sequence[int]
) -> QuerySet[UserMessage, int]:
    """
    Returns a subset of `message_ids` containing only messages the
    user has a UserMessage for.  Makes O(1) database queries.
    Note that this is not sufficient for access verification for
    stream messages.

    See `access_message`, `bulk_access_messages` for proper message access
    checks that follow our security model.
    """
    return UserMessage.objects.filter(
        user_profile_id=user_profile_id,
        message_id__in=message_ids,
    ).values_list("message_id", flat=True)


_rust_group_dm_member_ids = load_native_contract(
    "ZULIP_RUST_PREPARED_GROUP_DM_MEMBER_IDS", "PREPARED_GROUP_DM_MEMBER_IDS_API"
)


def _format_group_dm_members(user_ids: list[int]) -> str:
    native = getattr(_rust_group_dm_member_ids, "format_prepared_group_dm_member_ids", None)
    if callable(native):
        result = cast("str | None", native(user_ids))
        if result is not None:
            return result
    return ",".join(str(uid) for uid in sorted(user_ids))


def direct_message_group_users(recipient_id: int) -> str:
    display_recipient: list[UserDisplayRecipient] = get_display_recipient_by_id(
        recipient_id,
        Recipient.DIRECT_MESSAGE_GROUP,
        None,
    )

    return _format_group_dm_members([obj["id"] for obj in display_recipient])


def get_inactive_recipient_ids(user_profile: UserProfile) -> list[int]:
    rows = (
        get_stream_subscriptions_for_user(user_profile)
        .filter(
            active=False,
        )
        .values(
            "recipient_id",
        )
    )
    inactive_recipient_ids = [row["recipient_id"] for row in rows]
    return inactive_recipient_ids


def get_muted_stream_ids(user_profile: UserProfile) -> set[int]:
    rows = (
        get_stream_subscriptions_for_user(user_profile)
        .filter(
            active=True,
            is_muted=True,
        )
        .values(
            "recipient__type_id",
        )
    )
    muted_stream_ids = {row["recipient__type_id"] for row in rows}
    return muted_stream_ids


def get_starred_message_ids(user_profile: UserProfile) -> list[int]:
    return list(
        UserMessage.objects.filter(
            user_profile=user_profile,
        )
        .extra(  # noqa: S610
            where=[UserMessage.where_starred()],
        )
        .order_by(
            "message_id",
        )
        .values_list("message_id", flat=True)[0:10000]
    )


def get_raw_unread_data(
    user_profile: UserProfile, message_ids: list[int] | None = None
) -> RawUnreadMessagesResult:
    excluded_recipient_ids = get_inactive_recipient_ids(user_profile)
    first_visible_message_id = get_first_visible_message_id(user_profile.realm)
    user_msgs = (
        UserMessage.objects.filter(
            user_profile=user_profile,
            message_id__gte=first_visible_message_id,
        )
        .exclude(
            message__recipient_id__in=excluded_recipient_ids,
        )
        .annotate(
            recipient_id=F("message__recipient_id"),
            sender_id=F("message__sender_id"),
            topic=F(MESSAGE__TOPIC),
        )
        .values(
            "message_id",
            "sender_id",
            "topic",
            "flags",
            "recipient_id",
        )
        # Descending order, so truncation keeps the latest unreads.
        .order_by("-message_id")
    )

    if message_ids is not None:
        # When users are marking just a few messages as unread, we just need
        # those ids, and we know they're unread.
        user_msgs = user_msgs.filter(message_id__in=message_ids)
    else:
        # At page load we need all unread messages.
        user_msgs = user_msgs.extra(  # noqa: S610
            where=[UserMessage.where_unread()],
        )

    with connection.cursor() as cursor:
        try:
            # Force-disable (parallel) bitmap heap scans.  The
            # parallel nature of this means that the LIMIT cannot be
            # pushed down into the walk of the index, and it also
            # requires an additional outer sort -- which is all
            # unnecessary, as the zerver_usermessage_unread_message_id
            # index is properly ordered already.  This is all due to
            # statistics mis-estimations, since partial indexes do not
            # have their own statistics.
            cursor.execute("SET enable_bitmapscan TO off")

            # Limit unread messages for performance reasons.  We do this
            # inside a CTE, such that the join to Recipients, below, can't be
            # implied to remove rows, and thus allows a Nested Loop join,
            # potentially memoized to reduce the number of Recipient lookups.
            cte = CTE(user_msgs[:MAX_UNREAD_MESSAGES])

            user_msgs = (
                with_cte(cte, select=cte.join(Recipient, id=cte.col.recipient_id))
                .annotate(
                    message_id=cte.col.message_id,
                    sender_id=cte.col.sender_id,
                    recipient_id=cte.col.recipient_id,
                    topic=cte.col.topic,
                    flags=cte.col.flags,
                    recipient__type=F("type"),
                    recipient__type_id=F("type_id"),
                )
                .values(
                    "message_id",
                    "sender_id",
                    "topic",
                    "flags",
                    "recipient_id",
                    "recipient__type",
                    "recipient__type_id",
                )
                # Output in ascending order. We can't just reverse,
                # since the CTE join does not guarantee that it
                # preserves the original descending order.
                .order_by("message_id")
            )

            rows = list(user_msgs)
        finally:
            cursor.execute("SET enable_bitmapscan TO on")
        return extract_unread_data_from_um_rows(rows, user_profile)


_raw_unread_backend = load_native_contract(
    "ZULIP_RUST_RAW_UNREAD_PRESENTATION", "UNREAD_RAW_PRESENTATION_API"
)
_assemble_raw_unread_payload = getattr(_raw_unread_backend, "assemble_raw_unread_payload", None)


def extract_unread_data_from_um_rows(
    rows: list[dict[str, Any]], user_profile: UserProfile | None
) -> RawUnreadMessagesResult:
    pm_dict: dict[int, RawUnreadDirectMessageDict] = {}
    stream_dict: dict[int, RawUnreadStreamDict] = {}
    muted_stream_ids: set[int] = set()
    unmuted_stream_msgs: set[int] = set()
    direct_message_group_dict: dict[int, RawUnreadDirectMessageGroupDict] = {}
    mentions: set[int] = set()
    total_unreads = 0

    raw_unread_messages: RawUnreadMessagesResult = dict(
        pm_dict=pm_dict,
        stream_dict=stream_dict,
        muted_stream_ids=muted_stream_ids,
        unmuted_stream_msgs=unmuted_stream_msgs,
        huddle_dict=direct_message_group_dict,
        mentions=mentions,
        old_unreads_missing=False,
    )

    if user_profile is None:
        return raw_unread_messages

    muted_stream_ids = get_muted_stream_ids(user_profile)
    raw_unread_messages["muted_stream_ids"] = muted_stream_ids

    get_topic_visibility_policy = build_get_topic_visibility_policy(user_profile)

    def is_row_muted(stream_id: int, recipient_id: int, topic_name: str) -> bool:
        stream_muted = stream_id in muted_stream_ids
        visibility_policy = get_topic_visibility_policy(recipient_id, topic_name)

        if stream_muted and visibility_policy in [
            UserTopic.VisibilityPolicy.UNMUTED,
            UserTopic.VisibilityPolicy.FOLLOWED,
        ]:
            return False

        if stream_muted:
            return True

        # muted topic in unmuted stream
        if visibility_policy == UserTopic.VisibilityPolicy.MUTED:
            return True

        # Messages sent by muted users are never unread, so we don't
        # need any logic related to muted users here.

        return False

    direct_message_group_cache: dict[int, str] = {}

    def get_direct_message_group_users(recipient_id: int) -> str:
        if recipient_id in direct_message_group_cache:
            return direct_message_group_cache[recipient_id]

        user_ids_string = direct_message_group_users(recipient_id)
        direct_message_group_cache[recipient_id] = user_ids_string
        return user_ids_string

    def direct_message_fields(recipient_id: int) -> tuple[bool, int | str]:
        user_ids_string = get_direct_message_group_users(recipient_id)
        user_ids = [int(uid) for uid in user_ids_string.split(",")]
        if len(user_ids) == 1:
            return True, user_ids[0]
        if len(user_ids) == 2:
            return True, user_ids[1] if user_ids[0] == profile_id else user_ids[0]
        return False, user_ids_string

    profile_id = user_profile.id
    native = _assemble_raw_unread_payload
    if callable(native):
        native(
            rows,
            raw_unread_messages,
            is_row_muted,
            direct_message_fields,
            (
                Recipient.STREAM,
                Recipient.DIRECT_MESSAGE_GROUP,
                int(UserMessage.flags.mentioned),
                int(UserMessage.flags.stream_wildcard_mentioned)
                | int(UserMessage.flags.topic_wildcard_mentioned),
                MAX_UNREAD_MESSAGES,
            ),
        )
        return raw_unread_messages

    for row in rows:
        total_unreads += 1
        message_id = row["message_id"]
        msg_type = row["recipient__type"]
        recipient_id = row["recipient_id"]

        if msg_type == Recipient.STREAM:
            stream_id = row["recipient__type_id"]
            topic_name = row["topic"]
            stream_dict[message_id] = dict(
                stream_id=stream_id,
                topic=topic_name,
            )
            if not is_row_muted(stream_id, recipient_id, topic_name):
                unmuted_stream_msgs.add(message_id)

        elif msg_type == Recipient.DIRECT_MESSAGE_GROUP:
            user_ids_string = get_direct_message_group_users(recipient_id)
            user_ids = [int(uid) for uid in user_ids_string.split(",")]

            # For API compatibility, we populate pm_dict for 1:1 and self DMs
            # so clients relying on pm_dict continue to work during the migration.
            # We populate direct_message_group_dict for group size > 2.
            if len(user_ids) <= 2:
                if len(user_ids) == 1:
                    # For self-DM, other_user_id is the user's own id
                    other_user_id = user_ids[0]
                else:
                    # For 1:1 DM, other_user_id is the other participant
                    other_user_id = user_ids[1] if user_ids[0] == user_profile.id else user_ids[0]

                pm_dict[message_id] = dict(
                    other_user_id=other_user_id,
                )
            else:
                direct_message_group_dict[message_id] = dict(
                    user_ids_string=user_ids_string,
                )

        # TODO: Add support for alert words here as well.
        is_mentioned = (row["flags"] & UserMessage.flags.mentioned) != 0
        is_stream_wildcard_mentioned = (
            row["flags"] & UserMessage.flags.stream_wildcard_mentioned
        ) != 0
        is_topic_wildcard_mentioned = (
            row["flags"] & UserMessage.flags.topic_wildcard_mentioned
        ) != 0
        if is_mentioned:
            mentions.add(message_id)
        if is_stream_wildcard_mentioned or is_topic_wildcard_mentioned:
            if msg_type == Recipient.STREAM:
                stream_id = row["recipient__type_id"]
                topic_name = row["topic"]
                if not is_row_muted(stream_id, recipient_id, topic_name):
                    mentions.add(message_id)
            else:  # nocoverage # TODO: Test wildcard mentions in direct messages.
                mentions.add(message_id)

    # Record whether the user had more than MAX_UNREAD_MESSAGES total
    # unreads -- that's a state where Zulip's behavior will start to
    # be erroneous, and clients should display a warning.
    raw_unread_messages["old_unreads_missing"] = total_unreads == MAX_UNREAD_MESSAGES

    return raw_unread_messages


def aggregate_streams(
    *, input_dict: dict[int, RawUnreadStreamDict], allow_empty_topic_name: bool
) -> list[UnreadStreamInfo]:
    lookup_dict: dict[tuple[int, str], UnreadStreamInfo] = {}
    for message_id, attribute_dict in input_dict.items():
        stream_id = attribute_dict["stream_id"]
        topic_name = attribute_dict["topic"]
        if topic_name == "" and not allow_empty_topic_name:
            topic_name = Message.EMPTY_TOPIC_FALLBACK_NAME
        lookup_key = (stream_id, topic_name.lower())
        if lookup_key not in lookup_dict:
            obj = UnreadStreamInfo(
                stream_id=stream_id,
                topic=topic_name,
                unread_message_ids=[],
            )
            lookup_dict[lookup_key] = obj

        bucket = lookup_dict[lookup_key]
        bucket["unread_message_ids"].append(message_id)

    for dct in lookup_dict.values():
        dct["unread_message_ids"].sort()

    sorted_keys = sorted(lookup_dict.keys())

    return [lookup_dict[k] for k in sorted_keys]


def aggregate_pms(
    *, input_dict: dict[int, RawUnreadDirectMessageDict]
) -> list[UnreadDirectMessageInfo]:
    lookup_dict: dict[int, UnreadDirectMessageInfo] = {}
    for message_id, attribute_dict in input_dict.items():
        other_user_id = attribute_dict["other_user_id"]
        if other_user_id not in lookup_dict:
            # The `sender_id` field here is only supported for
            # legacy mobile clients. Its actual semantics are the same
            # as `other_user_id`.
            obj = UnreadDirectMessageInfo(
                other_user_id=other_user_id,
                sender_id=other_user_id,
                unread_message_ids=[],
            )
            lookup_dict[other_user_id] = obj

        bucket = lookup_dict[other_user_id]
        bucket["unread_message_ids"].append(message_id)

    for dct in lookup_dict.values():
        dct["unread_message_ids"].sort()

    sorted_keys = sorted(lookup_dict.keys())

    return [lookup_dict[k] for k in sorted_keys]


def aggregate_direct_message_groups(
    *, input_dict: dict[int, RawUnreadDirectMessageGroupDict]
) -> list[UnreadDirectMessageGroupInfo]:
    lookup_dict: dict[str, UnreadDirectMessageGroupInfo] = {}
    for message_id, attribute_dict in input_dict.items():
        user_ids_string = attribute_dict["user_ids_string"]
        if user_ids_string not in lookup_dict:
            obj = UnreadDirectMessageGroupInfo(
                user_ids_string=user_ids_string,
                unread_message_ids=[],
            )
            lookup_dict[user_ids_string] = obj

        bucket = lookup_dict[user_ids_string]
        bucket["unread_message_ids"].append(message_id)

    for dct in lookup_dict.values():
        dct["unread_message_ids"].sort()

    sorted_keys = sorted(lookup_dict.keys())

    return [lookup_dict[k] for k in sorted_keys]


def aggregate_unread_data(
    raw_data: RawUnreadMessagesResult, allow_empty_topic_name: bool
) -> UnreadMessagesResult:
    native = native_aggregate_unread(
        raw_data, allow_empty_topic_name, Message.EMPTY_TOPIC_FALLBACK_NAME
    )
    if native is not None:
        return native

    pm_dict = raw_data["pm_dict"]
    stream_dict = raw_data["stream_dict"]
    unmuted_stream_msgs = raw_data["unmuted_stream_msgs"]
    direct_message_group_dict = raw_data["huddle_dict"]
    mentions = list(raw_data["mentions"])

    count = len(pm_dict) + len(unmuted_stream_msgs) + len(direct_message_group_dict)

    pm_objects = aggregate_pms(input_dict=pm_dict)
    stream_objects = aggregate_streams(
        input_dict=stream_dict, allow_empty_topic_name=allow_empty_topic_name
    )
    direct_message_groups = aggregate_direct_message_groups(input_dict=direct_message_group_dict)

    result: UnreadMessagesResult = dict(
        pms=pm_objects,
        streams=stream_objects,
        huddles=direct_message_groups,
        mentions=mentions,
        count=count,
        old_unreads_missing=raw_data["old_unreads_missing"],
    )

    return result


def apply_unread_message_event(
    user_profile: UserProfile,
    state: RawUnreadMessagesResult,
    message: dict[str, Any],
    flags: list[str],
) -> None:
    message_id = message["id"]
    private_plan = None
    if message["type"] == "stream":
        recipient_type = "stream"
    elif message["type"] == "private":
        if (
            native_unread_replay.has_private_arrival_planner()
            and type(user_profile) is UserProfile
            and type(message) is dict
            and all(type(key) is str for key in message)
            and type(message["type"]) is str
        ):
            private_plan = native_unread_replay.plan_private_arrival(
                user_profile.id, message.get("display_recipient")
            )
        if private_plan is not None:
            recipient_type = "private" if private_plan[0] is not None else "huddle"
        else:
            others = [
                recip for recip in message["display_recipient"] if recip["id"] != user_profile.id
            ]
            if len(others) <= 1:
                recipient_type = "private"
            else:
                recipient_type = "huddle"
    else:
        raise AssertionError("Invalid message type {}".format(message["type"]))

    if recipient_type == "stream":
        stream_id = message["stream_id"]
        topic_name = message[TOPIC_NAME]
        prepared_row = RawUnreadStreamDict(stream_id=stream_id, topic=topic_name)
        apply = native_unread_replay.apply_prepared_unread_stream_arrival
        if apply is not None and type(state) is dict:
            apply(
                state,
                message_id,
                stream_id,
                prepared_row,
                lambda: get_topic_visibility_policy(
                    user_profile,
                    stream_id,
                    topic_name=maybe_rename_general_chat_to_empty_topic(topic_name),
                ),
                UserTopic.VisibilityPolicy.MUTED,
                (UserTopic.VisibilityPolicy.UNMUTED, UserTopic.VisibilityPolicy.FOLLOWED),
            )
        else:
            state["stream_dict"][message_id] = prepared_row

            stream_muted = stream_id in state["muted_stream_ids"]
            visibility_policy = get_topic_visibility_policy(
                user_profile,
                stream_id,
                topic_name=maybe_rename_general_chat_to_empty_topic(topic_name),
            )
            # A stream message is unmuted if it belongs to:
            # * a not muted topic in a normal stream
            # * an unmuted or followed topic in a muted stream
            if (not stream_muted and visibility_policy != UserTopic.VisibilityPolicy.MUTED) or (
                stream_muted
                and visibility_policy
                in [UserTopic.VisibilityPolicy.UNMUTED, UserTopic.VisibilityPolicy.FOLLOWED]
            ):
                state["unmuted_stream_msgs"].add(message_id)

    elif recipient_type == "private":
        if private_plan is not None:
            other_user_id = private_plan[0]
            assert other_user_id is not None
        elif len(others) == 1:
            other_user_id = others[0]["id"]
        else:
            other_user_id = user_profile.id

        record = native_unread_replay.record_prepared_private_unread_arrival
        if record is not None and type(state) is dict:
            record(state, message_id, other_user_id, False)
        else:
            state["pm_dict"][message_id] = RawUnreadDirectMessageDict(other_user_id=other_user_id)

    else:
        if private_plan is not None:
            user_ids_string = private_plan[1]
            assert user_ids_string is not None
        else:
            display_recipient = message["display_recipient"]
            user_ids = [obj["id"] for obj in display_recipient]
            user_ids = sorted(user_ids)
            user_ids_string = ",".join(str(uid) for uid in user_ids)

        record = native_unread_replay.record_prepared_private_unread_arrival
        if record is not None and type(state) is dict:
            record(state, message_id, user_ids_string, True)
        else:
            state["huddle_dict"][message_id] = RawUnreadDirectMessageGroupDict(
                user_ids_string=user_ids_string
            )

    apply_mentions = native_unread_replay.apply_prepared_unread_mention_flags
    if apply_mentions is not None and type(state) is dict:
        apply_mentions(state, message_id, flags)
    else:
        if "mentioned" in flags:
            state["mentions"].add(message_id)
        if (
            "stream_wildcard_mentioned" in flags or "topic_wildcard_mentioned" in flags
        ) and message_id in state["unmuted_stream_msgs"]:
            state["mentions"].add(message_id)


def remove_message_id_from_unread_mgs(state: RawUnreadMessagesResult, message_id: int) -> None:
    # The opposite of apply_unread_message_event; removes a read or
    # deleted message from a raw_unread_msgs data structure.
    state["pm_dict"].pop(message_id, None)
    state["stream_dict"].pop(message_id, None)
    state["huddle_dict"].pop(message_id, None)
    state["unmuted_stream_msgs"].discard(message_id)
    state["mentions"].discard(message_id)


def format_unread_message_details(
    my_user_id: int,
    raw_unread_data: RawUnreadMessagesResult,
) -> dict[str, MessageDetails]:
    native = native_format_unread_details(my_user_id, raw_unread_data, MessageDetails)
    if native is not None:
        return native

    unread_data = {}

    for message_id, private_message_details in raw_unread_data["pm_dict"].items():
        other_user_id = private_message_details["other_user_id"]
        if other_user_id == my_user_id:
            user_ids = []
        else:
            user_ids = [other_user_id]

        # Note that user_ids excludes ourself, even for the case we send messages
        # to ourself.
        message_details = MessageDetails(
            type="private",
            user_ids=user_ids,
        )
        if message_id in raw_unread_data["mentions"]:
            message_details.mentioned = True
        unread_data[str(message_id)] = message_details

    for message_id, stream_message_details in raw_unread_data["stream_dict"].items():
        unmuted_stream_msg = message_id in raw_unread_data["unmuted_stream_msgs"]

        message_details = MessageDetails(
            type="stream",
            stream_id=stream_message_details["stream_id"],
            topic=stream_message_details["topic"],
            # Clients don't need this detail, but we need it internally for apply_events.
            unmuted_stream_msg=unmuted_stream_msg,
        )
        if message_id in raw_unread_data["mentions"]:
            message_details.mentioned = True
        unread_data[str(message_id)] = message_details

    for message_id, huddle_message_details in raw_unread_data["huddle_dict"].items():
        # The client wants a list of user_ids in the conversation, excluding ourself,
        # that is sorted in numerical order.
        user_ids = sorted(
            user_id
            for s in huddle_message_details["user_ids_string"].split(",")
            if (user_id := int(s)) != my_user_id
        )
        message_details = MessageDetails(
            type="private",
            user_ids=user_ids,
        )
        if message_id in raw_unread_data["mentions"]:
            message_details.mentioned = True
        unread_data[str(message_id)] = message_details

    return unread_data


def add_message_to_unread_msgs(
    my_user_id: int,
    state: RawUnreadMessagesResult,
    message_id: int,
    message_details: MessageDetailsDict,
) -> None:
    if message_details.get("mentioned"):
        state["mentions"].add(message_id)

    if message_details["type"] == "private":
        user_ids: list[int] = message_details["user_ids"]
        user_ids = [user_id for user_id in user_ids if user_id != my_user_id]
        if user_ids == []:
            state["pm_dict"][message_id] = RawUnreadDirectMessageDict(
                other_user_id=my_user_id,
            )
        elif len(user_ids) == 1:
            state["pm_dict"][message_id] = RawUnreadDirectMessageDict(
                other_user_id=user_ids[0],
            )
        else:
            user_ids.append(my_user_id)
            user_ids_string = ",".join(str(user_id) for user_id in sorted(user_ids))
            state["huddle_dict"][message_id] = RawUnreadDirectMessageGroupDict(
                user_ids_string=user_ids_string,
            )
    elif message_details["type"] == "stream":
        state["stream_dict"][message_id] = RawUnreadStreamDict(
            stream_id=message_details["stream_id"],
            topic=message_details["topic"],
        )
        if message_details["unmuted_stream_msg"]:
            state["unmuted_stream_msgs"].add(message_id)


def estimate_recent_messages(realm: Realm, hours: int) -> int:
    stat = COUNT_STATS["messages_sent:is_bot:hour"]
    d = timezone_now() - timedelta(hours=hours)
    return (
        RealmCount.objects.filter(property=stat.property, end_time__gt=d, realm=realm).aggregate(
            Sum("value")
        )["value__sum"]
        or 0
    )


def get_first_visible_message_id(realm: Realm) -> int:
    return realm.first_visible_message_id


def maybe_update_first_visible_message_id(realm: Realm, lookback_hours: int) -> None:
    recent_messages_count = estimate_recent_messages(realm, lookback_hours)
    if realm.message_visibility_limit is not None and recent_messages_count > 0:
        update_first_visible_message_id(realm)


def update_first_visible_message_id(realm: Realm) -> None:
    if realm.message_visibility_limit is None:
        realm.first_visible_message_id = 0
    else:
        try:
            first_visible_message_id = (
                # Uses index: zerver_message_realm_id
                Message.objects.filter(realm=realm, id__gte=realm.first_visible_message_id)
                .values("id")
                .order_by("-id")[realm.message_visibility_limit - 1]["id"]
            )
        except IndexError:
            # There are not enough messages after the old
            # first_visible_message_id to satisfy the
            # message_visibility_limit.  This means that there has
            # been a net loss of messages, or message_visibility_limit
            # has gone up.  Redo the query without the `id__gte`
            # limit.
            try:
                first_visible_message_id = (
                    # Uses index: zerver_message_realm_id
                    Message.objects.filter(realm=realm)
                    .values("id")
                    .order_by("-id")[realm.message_visibility_limit - 1]["id"]
                )
            except IndexError:
                # The message_visibility_limit does include all of the messages in the realm; set to 0.
                first_visible_message_id = 0
        realm.first_visible_message_id = first_visible_message_id
    realm.save(update_fields=["first_visible_message_id"])


def get_last_message_id() -> int:
    # We generally use this function to populate RealmAuditLog, and
    # the max id here is actually system-wide, not per-realm.  I
    # assume there's some advantage in not filtering by realm.
    last_id = Message.objects.aggregate(Max("id"))["id__max"]
    if last_id is None:
        # During initial realm creation, there might be 0 messages in
        # the database; in that case, the `aggregate` query returns
        # None.  Since we want an int for "beginning of time", use -1.
        last_id = -1
    return last_id


def _get_recent_conversations_via_direct_message_group(
    user_profile_id: int,
) -> list[tuple[int, int]]:
    """
    This function fetches the most recent DM conversations for this
    user, returning (recipient_id, max_message_id) pairs.
    """
    RECENT_CONVERSATIONS_LIMIT = 1000

    recent_pm_message_ids = (
        UserMessage.objects.filter(user_profile_id=user_profile_id)
        .extra(where=[UserMessage.where_flag_is_present(UserMessage.flags.is_private)])  # noqa: S610
        .order_by("-message_id")
        .values_list("message_id", flat=True)[:RECENT_CONVERSATIONS_LIMIT]
    )

    return list(
        Message.objects.filter(
            id__in=recent_pm_message_ids,
        )
        .values("recipient_id")
        .annotate(max_message_id=Max("id"))
        .values_list("recipient_id", "max_message_id")
    )


class RecentPrivateConversationDict(TypedDict):
    max_message_id: int
    pinned: bool


def get_recent_private_conversations(
    user_profile: UserProfile,
) -> dict[frozenset[int], RecentPrivateConversationDict]:
    """
    We return a dictionary structure for convenient modification
    below; this structure is converted into its final form by
    post_process.
    """
    recent_conversations = _get_recent_conversations_via_direct_message_group(user_profile.id)
    recipient_to_max_message_id = dict(recent_conversations)
    # A pinned conversation can be older than the recent-message window.
    pinned_recipients = Subscription.objects.filter(
        user_profile=user_profile, recipient__type=Recipient.DIRECT_MESSAGE_GROUP, pin_to_top=True
    ).values("recipient_id")
    older_pinned_conversations = (
        UserMessage.objects.filter(
            user_profile=user_profile,
            message__recipient_id__in=pinned_recipients,
        )
        .exclude(message__recipient_id__in=recipient_to_max_message_id)
        .values("message__recipient_id")
        .annotate(max_message_id=Max("message_id"))
        .values_list("message__recipient_id", "max_message_id")
    )
    recipient_to_max_message_id.update(older_pinned_conversations)
    all_recipients = set(recipient_to_max_message_id)

    # A single scan of these subscriptions yields both the other
    # participants (others' rows) and whether we've pinned it (our row).
    recipient_map: dict[int, list[int]] = defaultdict(list)
    pinned_recipient_ids: set[int] = set()
    subscriptions = Subscription.objects.filter(recipient_id__in=all_recipients).values_list(
        "recipient_id", "user_profile_id", "pin_to_top"
    )
    rows: Iterable[tuple[int, int, bool]] = subscriptions
    if native_recent_conversations.projected_assembly_available():
        # Iterating the QuerySet fills its normal result cache. If Rust
        # declines a row, the Python path reuses exactly the same SQL result.
        native = native_recent_conversations.assemble_projected(
            user_profile.id, recipient_to_max_message_id, subscriptions
        )
        if native is not None:
            return native
    elif native_recent_conversations.assembly_available():
        materialized = list(subscriptions)
        native = native_recent_conversations.assemble(
            user_profile.id, recipient_to_max_message_id, materialized
        )
        if native is not None:
            return native
        rows = materialized

    for recipient_id, subscriber_id, pin_to_top in rows:
        if subscriber_id == user_profile.id:
            if pin_to_top:
                pinned_recipient_ids.add(recipient_id)
        else:
            recipient_map[recipient_id].append(subscriber_id)

    return {
        frozenset(recipient_map[recipient_id]): {
            "max_message_id": max_message_id,
            "pinned": recipient_id in pinned_recipient_ids,
        }
        for recipient_id, max_message_id in recipient_to_max_message_id.items()
    }


def can_mention_many_users(sender: UserProfile) -> bool:
    """Helper function for 'topic_wildcard_mention_allowed' and
    'stream_wildcard_mention_allowed' to check if the sender is allowed to use
    wildcard mentions based on the 'can_mention_many_users_group' setting of that realm.
    This check is used only if the participants count in the topic or the subscribers
    count in the stream is greater than 'Realm.WILDCARD_MENTION_THRESHOLD'.
    """
    return sender.has_permission("can_mention_many_users_group")


def topic_wildcard_mention_allowed(
    sender: UserProfile, topic_participant_count: int, realm: Realm
) -> bool:
    if topic_participant_count <= Realm.WILDCARD_MENTION_THRESHOLD:
        return True
    return can_mention_many_users(sender)


def stream_wildcard_mention_allowed(sender: UserProfile, stream: Stream, realm: Realm) -> bool:
    # If there are fewer than Realm.WILDCARD_MENTION_THRESHOLD, we
    # allow sending.  In the future, we may want to make this behavior
    # a default, and also just allow explicitly setting whether this
    # applies to a stream as an override.
    if num_subscribers_for_stream_id(stream.id) <= Realm.WILDCARD_MENTION_THRESHOLD:
        return True
    return can_mention_many_users(sender)


def check_user_group_mention_allowed(sender: UserProfile, user_group_ids: list[int]) -> None:
    user_groups = NamedUserGroup.objects.filter(id__in=user_group_ids).select_related(
        "can_mention_group", "can_mention_group__named_user_group"
    )

    for group in user_groups:
        if not sender_can_mention_group(sender, group):
            raise JsonableError(
                _("You are not allowed to mention user group '{user_group_name}'.").format(
                    user_group_name=group.name
                )
            )


def parse_message_time_limit_setting(
    value: int | str,
    special_values_map: Mapping[str, int | None],
    *,
    setting_name: str,
) -> int | None:
    if isinstance(value, str) and value in special_values_map:
        return special_values_map[value]
    if isinstance(value, str) or value <= 0:
        raise RequestVariableConversionError(setting_name, value)
    assert isinstance(value, int)
    return value


def visibility_policy_for_participation(
    sender: UserProfile,
    is_stream_muted: bool | None,
) -> int | None:
    """
    This function determines the visibility policy to set when a user
    participates in a topic, depending on the 'automatically_follow_topics_policy'
    and 'automatically_unmute_topics_in_muted_streams_policy' settings.
    """
    if (
        sender.automatically_follow_topics_policy
        == UserProfile.AUTOMATICALLY_CHANGE_VISIBILITY_POLICY_ON_PARTICIPATION
    ):
        return UserTopic.VisibilityPolicy.FOLLOWED

    if (
        is_stream_muted
        and sender.automatically_unmute_topics_in_muted_streams_policy
        == UserProfile.AUTOMATICALLY_CHANGE_VISIBILITY_POLICY_ON_PARTICIPATION
    ):
        return UserTopic.VisibilityPolicy.UNMUTED

    return None


def visibility_policy_for_send(
    sender: UserProfile,
    is_stream_muted: bool | None,
) -> int | None:
    if (
        sender.automatically_follow_topics_policy
        == UserProfile.AUTOMATICALLY_CHANGE_VISIBILITY_POLICY_ON_SEND
    ):
        return UserTopic.VisibilityPolicy.FOLLOWED

    if (
        is_stream_muted
        and sender.automatically_unmute_topics_in_muted_streams_policy
        == UserProfile.AUTOMATICALLY_CHANGE_VISIBILITY_POLICY_ON_SEND
    ):
        return UserTopic.VisibilityPolicy.UNMUTED

    return None


def visibility_policy_for_send_message(
    sender: UserProfile,
    message: Message,
    stream: Stream,
    is_stream_muted: bool | None,
    current_visibility_policy: int,
) -> int | None:
    """
    This function determines the visibility policy to set when a message
    is sent to a topic, depending on the 'automatically_follow_topics_policy'
    and 'automatically_unmute_topics_in_muted_streams_policy' settings.

    It returns None when the policies can't make it more visible than the
    current visibility policy.
    """
    # We prioritize 'FOLLOW' over 'UNMUTE' in muted streams.
    # We need to carefully handle the following two cases:
    #
    # 1. When an action qualifies for multiple values. Example:
    #    - starting a topic is INITIATION, PARTICIPATION as well as SEND
    #    - sending a non-first message is PARTICIPATION as well as SEND
    # action | 'automatically_follow_topics_policy' | 'automatically_unmute_topics_in_muted_streams_policy' | visibility_policy
    #  start |    ON_PARTICIPATION / ON_SEND        |                   ON_INITIATION                       |     FOLLOWED
    #  send  |    ON_SEND / ON_PARTICIPATION        |              ON_PARTICIPATION / ON_SEND               |     FOLLOWED
    #
    # 2. When both the policies have the same values.
    # action | 'automatically_follow_topics_policy' | 'automatically_unmute_topics_in_muted_streams_policy' | visibility_policy
    #  start |         ON_INITIATION                |                   ON_INITIATION                       |     FOLLOWED
    #  partc |       ON_PARTICIPATION               |                 ON_PARTICIPATION                      |     FOLLOWED
    #  send  |           ON_SEND                    |                     ON_SEND                           |     FOLLOWED
    visibility_policy = None

    if current_visibility_policy == UserTopic.VisibilityPolicy.FOLLOWED:
        return visibility_policy

    visibility_policy_participation = visibility_policy_for_participation(sender, is_stream_muted)
    visibility_policy_send = visibility_policy_for_send(sender, is_stream_muted)

    if UserTopic.VisibilityPolicy.FOLLOWED in (
        visibility_policy_participation,
        visibility_policy_send,
    ):
        return UserTopic.VisibilityPolicy.FOLLOWED

    if UserTopic.VisibilityPolicy.UNMUTED in (
        visibility_policy_participation,
        visibility_policy_send,
    ):
        visibility_policy = UserTopic.VisibilityPolicy.UNMUTED

    # If a topic has a visibility policy set, it can't be the case
    # of initiation. We return early, thus saving a DB query.
    if current_visibility_policy != UserTopic.VisibilityPolicy.INHERIT:
        if visibility_policy and current_visibility_policy == visibility_policy:
            return None
        return visibility_policy

    # Now we need to check if the user initiated the topic.
    old_accessible_messages_in_topic: QuerySet[Message] | QuerySet[UserMessage]
    if can_access_stream_history(sender, stream):
        old_accessible_messages_in_topic = messages_for_topic(
            realm_id=sender.realm_id,
            stream_recipient_id=message.recipient_id,
            topic_name=message.topic_name(),
        ).exclude(id=message.id)
    else:
        # We use the user's own message access to avoid leaking information in
        # private streams with protected history.
        old_accessible_messages_in_topic = UserMessage.objects.filter(
            user_profile=sender,
            message__recipient_id=message.recipient_id,
            message__subject__iexact=message.topic_name(),
            message__is_channel_message=True,
        ).exclude(message_id=message.id)

    if (
        sender.automatically_follow_topics_policy
        == UserProfile.AUTOMATICALLY_CHANGE_VISIBILITY_POLICY_ON_INITIATION
        and not old_accessible_messages_in_topic.exists()
    ):
        return UserTopic.VisibilityPolicy.FOLLOWED

    if (
        is_stream_muted
        and sender.automatically_unmute_topics_in_muted_streams_policy
        == UserProfile.AUTOMATICALLY_CHANGE_VISIBILITY_POLICY_ON_INITIATION
        and not old_accessible_messages_in_topic.exists()
    ):
        visibility_policy = UserTopic.VisibilityPolicy.UNMUTED

    return visibility_policy


def should_change_visibility_policy(
    new_visibility_policy: int,
    sender: UserProfile,
    stream_id: int,
    topic_name: str,
) -> bool:
    try:
        user_topic = UserTopic.objects.get(
            user_profile=sender, stream_id=stream_id, topic_name__iexact=topic_name
        )
    except UserTopic.DoesNotExist:
        return True
    current_visibility_policy = user_topic.visibility_policy

    if new_visibility_policy == current_visibility_policy:
        return False

    # The intent of these "automatically follow or unmute" policies is that they
    # can only increase the user's visibility policy for the topic. If a topic is
    # already FOLLOWED, we don't change the state to UNMUTED due to these policies.
    if current_visibility_policy == UserTopic.VisibilityPolicy.FOLLOWED:
        return False

    return True


def set_visibility_policy_possible(user_profile: UserProfile, message: Message) -> bool:
    """If the user can set a visibility policy."""
    if not message.is_channel_message:
        return False

    if user_profile.is_bot:
        return False

    if user_profile.realm != message.get_realm():
        return False

    return True


def remove_single_newlines(content: str) -> str:
    flatten_native = native_onboarding_text.flatten_prepared_onboarding_newlines
    if flatten_native is not None:
        result = flatten_native(content)
        if result is not None:
            return result

    content = content.strip("\n")
    return re.sub(r"(?<!\n)\n(?!\n|[-*] |[0-9]+\. ) *", " ", content)


def is_1_to_1_message(message: Message) -> bool:
    if message.recipient.type == Recipient.DIRECT_MESSAGE_GROUP:
        direct_message_group = DirectMessageGroup.objects.get(id=message.recipient.type_id)
        return direct_message_group.group_size <= 2

    return False


def is_message_to_self(message: Message) -> bool:
    """Using the same approach as is_1_to_1_message"""
    if message.recipient.type == Recipient.DIRECT_MESSAGE_GROUP:
        direct_message_group = DirectMessageGroup.objects.get(id=message.recipient.type_id)
        return direct_message_group.group_size == 1

    return False


def get_user_mentions_for_display(user_list: list[UserProfile | UserDisplayRecipient]) -> str:
    plan_native = getattr(_rust_display_mentions, "plan_display_mentions", None)
    if not callable(plan_native):
        return format_sorted_user_mentions(
            sorted(silent_mention_syntax_for_user(user) for user in user_list)
        )

    mentions = [silent_mention_syntax_for_user(user) for user in user_list]
    plan = cast("tuple[str | None, str] | None", plan_native(mentions, True))
    if plan is not None:
        return _render_display_mention_parts(*plan)
    return _format_sorted_user_mentions_python(sorted(mentions))


def format_sorted_user_mentions(recipient_list: list[str]) -> str:
    plan_native = getattr(_rust_display_mentions, "plan_display_mentions", None)
    if callable(plan_native):
        plan = cast("tuple[str | None, str] | None", plan_native(recipient_list, False))
        if plan is not None:
            return _render_display_mention_parts(*plan)
    return _format_sorted_user_mentions_python(recipient_list)


def _format_sorted_user_mentions_python(recipient_list: list[str]) -> str:
    if len(recipient_list) == 1:
        return recipient_list[0]

    last_user = recipient_list[-1]
    other_users = ", ".join(recipient_list[:-1])
    if len(recipient_list) > 2:
        other_users += ","
    return _render_display_mention_parts(other_users, last_user)


def _render_display_mention_parts(other_users: str | None, last_user: str) -> str:
    if other_users is None:
        return last_user
    template = _("{other_users} and {last_user}")
    fields = {"other_users": other_users, "last_user": last_user}
    native = _format_display_mention_text
    if callable(native):
        rendered = cast("str | None", native(template, fields))
        if rendered is not None:
            return rendered
    return template.format(**fields)

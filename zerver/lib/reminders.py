import os
import sys
from collections.abc import Callable
from enum import Enum
from importlib import import_module
from typing import cast

from django.conf import settings
from django.utils.translation import gettext as _
from django_stubs_ext import StrPromise

from zerver.lib import topic_link_util
from zerver.lib.compose_reply import (
    CHANNEL_MESSAGE_QUOTE_CONTEXT,
    DIRECT_MESSAGE_QUOTE_CONTEXT,
    MESSAGE_QUOTE_BODY,
)
from zerver.lib.display_recipient import get_display_recipient
from zerver.lib.exceptions import JsonableError, ResourceNotFoundError
from zerver.lib.markdown.fenced_code import get_unused_fence
from zerver.lib.mention import silent_mention_syntax_for_user
from zerver.lib.message import access_message, format_sorted_user_mentions, truncate_content
from zerver.lib.message_cache import MessageDict
from zerver.lib.native_backend import load_native_contract
from zerver.lib.scheduled_messages import build_scheduled_remove_event
from zerver.lib.topic_link_util import (
    TOPIC_LINK_SYNTAX_FOR_DISPLAY,
    escape_invalid_stream_topic_characters,
)
from zerver.lib.types import UserDisplayRecipient
from zerver.lib.url_encoding import message_link_url, stream_message_url
from zerver.models import Message, Stream, UserProfile
from zerver.models.scheduled_jobs import ScheduledMessage
from zerver.tornado.django_api import send_event_on_commit

_rust_reminder_recipient_labels = load_native_contract(
    "ZULIP_RUST_REMINDER_RECIPIENT_LABELS", "REMINDER_RECIPIENT_LABELS_API"
)
_reference_silent_mention = silent_mention_syntax_for_user

_rust_reminder_topic_caption = load_native_contract(
    "ZULIP_RUST_REMINDER_TOPIC_CAPTION", "REMINDER_TOPIC_CAPTION_API"
)
_reference_topic_escape = escape_invalid_stream_topic_characters
_reference_topic_regex = topic_link_util.invalid_stream_topic_regex
_reference_topic_mapping = topic_link_util.escape_mapping.copy()
_reference_topic_re_sub = topic_link_util.re.sub
_reference_topic_caption_template = TOPIC_LINK_SYNTAX_FOR_DISPLAY

_rust_reminder_widget_label = load_native_contract(
    "ZULIP_RUST_REMINDER_WIDGET_LABEL", "REMINDER_WIDGET_LABEL_API"
)
_rust_reminder_note_text = load_native_contract(
    "ZULIP_RUST_REMINDER_NOTE_TEXT", "REMINDER_NOTE_TEXT_API"
)
_rust_exact_reminder_quote = load_native_contract(
    "ZULIP_RUST_REMINDER_QUOTE_TEXT", "REMINDER_QUOTE_TEXT_API"
)
_rust_prepared_reminder_body = load_native_contract(
    "ZULIP_RUST_PREPARED_REMINDER_BODY", "PREPARED_REMINDER_BODY_API"
)
_render_prepared_reminder_lead = getattr(
    _rust_prepared_reminder_body, "format_prepared_reminder_lead", None
)
_render_prepared_reminder_caption = getattr(
    _rust_prepared_reminder_body, "format_prepared_reminder_caption", None
)
_render_prepared_reminder_widget_or_quote = getattr(
    _rust_prepared_reminder_body, "render_prepared_reminder_widget_or_quote", None
)
_reference_prepared_reminder_body = getattr(
    _rust_prepared_reminder_body, "format_prepared_reminder_body", None
)
_rust_prepared_reminder_context = load_native_contract(
    "ZULIP_RUST_PREPARED_REMINDER_CONTEXT", "PREPARED_REMINDER_CONTEXT_API"
)
_reference_quote_body = MESSAGE_QUOTE_BODY
_reference_unused_fence = get_unused_fence
_reference_truncate_content = truncate_content

_rust_reminder_quote = (
    import_module("_zulip_backend") if os.environ.get("ZULIP_RUST_REMINDER_QUOTE") == "1" else None
)
_rust_reminder_context = (
    import_module("_zulip_backend")
    if os.environ.get("ZULIP_RUST_REMINDER_CONTEXT") == "1"
    else None
)


USE_RUST_FOR_REMINDER_ACCESS = os.environ.get("ZULIP_RUST_REMINDER_ACCESS") == "1"


def access_reminder_target(user: UserProfile, message_id: int) -> Message:
    return access_message(
        user,
        message_id,
        is_modifying_message=False,
        use_rust_for_read_access=USE_RUST_FOR_REMINDER_ACCESS,
    )


def normalize_note_text(body: str) -> str:
    max_length = settings.MAX_REMINDER_NOTE_LENGTH
    rust_result: tuple[bool, str] | None = None
    normalize = getattr(_rust_reminder_note_text, "normalize_exact_reminder_note", None)
    if normalize is not None and type(body) is str:
        rust_result = cast("tuple[bool, str] | None", normalize(body, max_length))
    if (
        rust_result is None
        and _rust_reminder_context is not None
        and 0 <= max_length <= sys.maxsize
    ):
        rust_result = _rust_reminder_context.normalize_reminder_note(body, max_length)

    if rust_result is None:
        # Similar to zerver.lib.message.normalize_body
        body = body.rstrip().lstrip("\n")
        valid = len(body) <= max_length
    else:
        valid, body = rust_result
    if not valid:
        raise JsonableError(
            _("Maximum reminder note length: {max_length} characters").format(max_length=max_length)
        )

    return body


class ReminderRecipientType(Enum):
    CHANNEL = "channel"
    PRIVATE = "private"
    NOTE_TO_SELF = "note to self"


def _reminder_widget_label(body: str) -> str | None:
    select = getattr(_rust_reminder_widget_label, "reminder_widget_label", None)
    if select is not None and type(body) is str:
        # An invalid UTF-8 prefix cannot spell an ASCII widget name.
        return cast("str | None", select(body[:5]))
    if _rust_reminder_context is not None:
        return cast("str | None", _rust_reminder_context.reminder_widget_label(body[:5]))
    if body.startswith("/poll"):
        return "poll"
    if body.startswith("/todo"):
        return "todo list"
    return None


def _reminder_topic_link(channel: str, topic: str, url: str) -> str:
    render = getattr(_rust_reminder_topic_caption, "render_exact_reminder_topic_caption", None)
    mapping = topic_link_util.escape_mapping
    if (
        render is not None
        and escape_invalid_stream_topic_characters is _reference_topic_escape
        and TOPIC_LINK_SYNTAX_FOR_DISPLAY is _reference_topic_caption_template
        and topic_link_util.invalid_stream_topic_regex is _reference_topic_regex
        and topic_link_util.re.sub is _reference_topic_re_sub
        and type(mapping) is dict
        and len(mapping) == len(_reference_topic_mapping)
        and all(type(k) is str and type(v) is str for k, v in mapping.items())
        and mapping == _reference_topic_mapping
    ):
        result = render(channel, topic, url)
        if result is not None:
            return cast(str, result)
    if _rust_reminder_context is not None:
        old = _rust_reminder_context.reminder_channel_topic_link(channel, topic, url)
        if old is not None:
            return cast(str, old)
    escape = escape_invalid_stream_topic_characters
    label = TOPIC_LINK_SYNTAX_FOR_DISPLAY.format(
        channel_name=escape(channel),
        topic_name=escape(topic),
    )
    return f"[{label}]({url})"


def _reminder_recipient_mentions(
    sender_id: int, recipients: list[UserDisplayRecipient]
) -> list[str]:
    render = getattr(_rust_reminder_recipient_labels, "exact_reminder_recipient_labels", None)
    if render is not None and silent_mention_syntax_for_user is _reference_silent_mention:
        result = render(sender_id, recipients)
        if result is not None:
            return cast(list[str], result)
    if _rust_reminder_context is not None:
        old = _rust_reminder_context.reminder_direct_recipient_mentions(
            sender_id, [(user["id"], user["full_name"]) for user in recipients]
        )
        if old is not None:
            return cast(list[str], old)
    return sorted(
        silent_mention_syntax_for_user(user) for user in recipients if user["id"] != sender_id
    )


def _format_reminder_lead(
    note: str | None, plain_translation: Callable[[], str], note_translation: Callable[[], str]
) -> str:
    if _render_prepared_reminder_lead is not None:
        return _render_prepared_reminder_lead(note, plain_translation, note_translation)
    if note:
        return note_translation().format(note=note)
    return plain_translation()


def _format_reminder_caption(
    prepared_formats: dict[ReminderRecipientType, dict[str, str | StrPromise]],
    recipient_type: ReminderRecipientType,
    context: dict[str, str],
    widget: str | None,
) -> str:
    if _render_prepared_reminder_caption is not None:
        return _render_prepared_reminder_caption(prepared_formats, recipient_type, context, widget)
    if widget is not None:
        context.update(widget=widget)
    variant = "widget" if widget is not None else "text"
    return prepared_formats[recipient_type][variant].format_map(context)


def _try_render_reminder_body(
    content: str,
    caption: str,
    widget: str | None,
    has_exact_quote_contract: bool,
    quote_fields: Callable[[], tuple[str, int]],
) -> str | None:
    render = getattr(_rust_prepared_reminder_body, "format_prepared_reminder_body", None)
    if (
        _render_prepared_reminder_widget_or_quote is not None
        and render is _reference_prepared_reminder_body
    ):
        return _render_prepared_reminder_widget_or_quote(
            content, caption, widget, has_exact_quote_contract, quote_fields
        )
    if callable(render) and (widget is not None or has_exact_quote_contract):
        quote = None if widget is not None else quote_fields()
        return cast("str | None", render(content, caption, quote))
    return None


def _prepare_reminder_channel_context(sender: str, url: str, topic: str) -> dict[str, str]:
    prepare = getattr(_rust_prepared_reminder_context, "prepare_reminder_channel_context", None)
    if prepare is not None:
        return cast(dict[str, str], prepare(sender, url, topic))
    return dict(user_silent_mention=sender, conversation_url=url, topic_pretty_link=topic)


def _prepare_reminder_direct_context(
    sender: str, url: str, mentions: list[str]
) -> tuple[ReminderRecipientType, dict[str, str]]:
    prepare = getattr(_rust_prepared_reminder_context, "prepare_reminder_direct_context", None)
    if prepare is not None:
        kind, context = cast(
            tuple[str, dict[str, str]], prepare(sender, url, mentions, format_sorted_user_mentions)
        )
        return ReminderRecipientType(kind), context
    if not mentions:
        return ReminderRecipientType.NOTE_TO_SELF, dict(conversation_url=url)
    return ReminderRecipientType.PRIVATE, dict(
        user_silent_mention=sender,
        conversation_url=url,
        list_of_recipient_mentions=format_sorted_user_mentions(mentions),
    )


def get_reminder_formatted_content(
    message: Message, current_user: UserProfile, note: str | None = None
) -> str:
    if note:
        note = normalize_note_text(note)

    format_recipient_type_key: ReminderRecipientType
    user_silent_mention = silent_mention_syntax_for_user(message.sender)
    conversation_url = message_link_url(current_user.realm, MessageDict.wide_dict(message))

    if message.is_channel_message:
        # We don't need to check access here since we already have the message
        # whose access has already been checked by the caller.
        stream = Stream.objects.get(
            id=message.recipient.type_id,
            realm=current_user.realm,
        )
        url = stream_message_url(
            realm=None,
            message={
                "id": message.id,
                "stream_id": stream.id,
                "display_recipient": stream.name,
                "topic": message.topic_name(),
            },
            conversation_link=True,
        )
        topic_pretty_link = _reminder_topic_link(stream.name, message.topic_name(), url)
        content = _format_reminder_lead(
            note,
            lambda: _("You requested a reminder for the following message."),
            lambda: _("You requested a reminder for the following message. Note:\n > {note}"),
        )

        format_recipient_type_key = ReminderRecipientType.CHANNEL
        context = _prepare_reminder_channel_context(
            user_silent_mention, conversation_url, topic_pretty_link
        )
    else:
        content = _format_reminder_lead(
            note,
            lambda: _("You requested a reminder for the following direct message."),
            lambda: _(
                "You requested a reminder for the following direct message. Note:\n > {note}"
            ),
        )
        recipients: list[UserDisplayRecipient] = get_display_recipient(message.recipient)
        mentions = _reminder_recipient_mentions(message.sender_id, recipients)

        format_recipient_type_key, context = _prepare_reminder_direct_context(
            user_silent_mention, conversation_url, mentions
        )

    # Format the message content as a quote.
    content += "\n\n"

    REMINDER_FORMAT: dict[ReminderRecipientType, dict[str, str | StrPromise]] = {
        ReminderRecipientType.CHANNEL: {
            "widget": _(
                "{user_silent_mention} [sent]({conversation_url}) a {widget} in {topic_pretty_link}."
            ),
            "text": CHANNEL_MESSAGE_QUOTE_CONTEXT,
        },
        ReminderRecipientType.PRIVATE: {
            "widget": _(
                "{user_silent_mention} [sent]({conversation_url}) a {widget} to {list_of_recipient_mentions}."
            ),
            "text": DIRECT_MESSAGE_QUOTE_CONTEXT,
        },
        ReminderRecipientType.NOTE_TO_SELF: {
            "widget": _("You [sent]({conversation_url}) yourself a {widget}."),
            "text": _("You [sent]({conversation_url}) a note to yourself:"),
        },
    }

    widget = _reminder_widget_label(message.content)

    caption = _format_reminder_caption(REMINDER_FORMAT, format_recipient_type_key, context, widget)
    has_exact_quote_contract = (
        MESSAGE_QUOTE_BODY is _reference_quote_body
        and get_unused_fence is _reference_unused_fence
        and truncate_content is _reference_truncate_content
    )
    rendered = _try_render_reminder_body(
        content,
        caption,
        widget,
        has_exact_quote_contract,
        lambda: (message.content, settings.MAX_MESSAGE_LENGTH),
    )
    if rendered is not None:
        return rendered

    content += caption
    if widget is None:
        content += "\n"
        append_exact = getattr(_rust_exact_reminder_quote, "append_exact_reminder_quote", None)
        if append_exact is not None and has_exact_quote_contract:
            result = append_exact(content, message.content, settings.MAX_MESSAGE_LENGTH)
            if result is not None:
                return cast(str, result)
        if _rust_reminder_quote is not None and 0 <= settings.MAX_MESSAGE_LENGTH <= sys.maxsize:
            quoted: str | None = _rust_reminder_quote.append_reminder_quote(
                content, message.content, settings.MAX_MESSAGE_LENGTH
            )
            if quoted is not None:
                return quoted
        fence = get_unused_fence(message.content)
        length_without_message_content = len(
            content + MESSAGE_QUOTE_BODY.format(fence=fence, content="")
        )
        max_length = settings.MAX_MESSAGE_LENGTH - length_without_message_content
        msg_content = truncate_content(message.content, max_length, "\n[message truncated]")
        content += MESSAGE_QUOTE_BODY.format(
            fence=fence,
            content=msg_content,
        )
    return content


def access_reminder(user_profile: UserProfile, reminder_id: int) -> ScheduledMessage:
    try:
        return ScheduledMessage.objects.get(
            id=reminder_id, sender=user_profile, delivery_type=ScheduledMessage.REMIND
        )
    except ScheduledMessage.DoesNotExist:
        raise ResourceNotFoundError(_("Reminder does not exist"))


def notify_remove_reminder(user_profile: UserProfile, reminder_id: int) -> None:
    event = build_scheduled_remove_event(reminder_id, reminder=True)
    send_event_on_commit(user_profile.realm, event, [user_profile.id])

from collections.abc import Callable
from typing import cast

from django.conf import settings
from django.utils.functional import Promise
from django.utils.translation import gettext as _
from django.utils.translation import override as override_language

from zerver.actions.message_send import internal_send_private_message, internal_send_stream_message
from zerver.lib.display_recipient import get_display_recipient
from zerver.lib.markdown.fenced_code import get_unused_fence
from zerver.lib.mention import silent_mention_syntax_for_user
from zerver.lib.message import (
    get_user_mentions_for_display,
    is_1_to_1_message,
    is_message_to_self,
    truncate_content,
)
from zerver.lib.native_backend import load_native_contract
from zerver.lib.timestamp import datetime_to_global_time
from zerver.lib.topic_link_util import get_message_link_syntax
from zerver.lib.url_encoding import pm_message_url, stream_message_url
from zerver.models import Message, Realm, UserProfile
from zerver.models.recipients import Recipient
from zerver.models.streams import StreamTopicsPolicyEnum
from zerver.models.users import get_system_bot

# We shrink the truncate length for the reported message to ensure
# that the "notes" included by the reporting user fit within the
# limit. The extra 500 is an arbitrary buffer for all the extra
# template strings.
MAX_REPORT_MESSAGE_SNIPPET_LENGTH = (
    settings.MAX_MESSAGE_LENGTH - Realm.MAX_REPORT_MESSAGE_EXPLANATION_LENGTH - 500
)


_rust_report_preview = load_native_contract("ZULIP_RUST_REPORT_PREVIEW", "REPORT_PREVIEW_API")
_format_prepared_report_preview = cast(
    "Callable[[str, str, str, str, str], str | None] | None",
    getattr(_rust_report_preview, "format_prepared_report_preview", None),
)


def format_report_preview(
    reason: str | Promise, description: str, original_message: str, message: str
) -> str:
    fence = get_unused_fence(message)
    # Resolve the translation lazily, just before formatting the first field.
    # The fallback still handles strings with lone surrogates and custom input.
    native = _format_prepared_report_preview
    if native is not None and all(
        type(value) is str for value in (description, original_message, message, fence)
    ):
        reason = format(reason)
        preview = native(reason, description, original_message, message, fence)
        if preview is not None:
            return preview
    return f"""
```quote
**{reason}**. {description}
```

{fence} spoiler {original_message}
{message}
{fence}
"""


_rust_report_heading = load_native_contract("ZULIP_RUST_REPORT_HEADING", "REPORT_HEADING_API")
_format_prepared_report_heading = cast(
    "Callable[[str, dict[str, str]], str | None] | None",
    getattr(_rust_report_heading, "format_prepared_report_heading", None),
)


def format_report_heading(template: str, **fields: str) -> str:
    native = _format_prepared_report_heading
    if native is not None:
        result = native(template, fields)
        if result is not None:
            return result
    return template.format(**fields)


def send_message_report(
    reporting_user: UserProfile,
    realm: Realm,
    reported_message: Message,
    report_type: str,
    description: str,
) -> int | None:
    moderation_request_channel = realm.moderation_request_channel
    assert moderation_request_channel is not None

    reported_user = reported_message.sender
    reported_user_mention = silent_mention_syntax_for_user(reported_user)
    reporting_user_mention = silent_mention_syntax_for_user(reporting_user)
    report_reason = Realm.REPORT_MESSAGE_REASONS[report_type]
    reported_message_date_sent = datetime_to_global_time(reported_message.date_sent)

    # Build reported message header
    if is_1_to_1_message(reported_message):
        if reported_user != reporting_user:
            report_header = format_report_heading(
                _(
                    "{reporting_user_mention} reported a message sent by {reported_user_mention} at {reported_message_date_sent}."
                ),
                reporting_user_mention=reporting_user_mention,
                reported_user_mention=reported_user_mention,
                reported_message_date_sent=reported_message_date_sent,
            )
        else:
            # Clearly mention the direct message recipient if someone is
            # reporting their own message in a 1-on-1 direct message.
            if not is_message_to_self(reported_message):
                recipient_user = next(
                    silent_mention_syntax_for_user(user)
                    for user in get_display_recipient(reported_message.recipient)
                    if user["id"] != reporting_user.id
                )
            else:
                recipient_user = reporting_user_mention
            report_header = format_report_heading(
                _(
                    "{reporting_user_mention} reported a message sent by {reported_user_mention} to {recipient_user} at {reported_message_date_sent}."
                ),
                reporting_user_mention=reporting_user_mention,
                reported_user_mention=reported_user_mention,
                recipient_user=recipient_user,
                reported_message_date_sent=reported_message_date_sent,
            )
    elif reported_message.recipient.type == Recipient.DIRECT_MESSAGE_GROUP:
        report_header = format_report_heading(
            _(
                "{reporting_user_mention} reported a message sent by {reported_user_mention} to {list_of_direct_message_recipients} at {reported_message_date_sent}."
            ),
            reporting_user_mention=reporting_user_mention,
            reported_user_mention=reported_user_mention,
            list_of_direct_message_recipients=get_user_mentions_for_display(
                [
                    user
                    for user in get_display_recipient(reported_message.recipient)
                    if user["id"] != reported_user.id
                ]
            ),
            reported_message_date_sent=reported_message_date_sent,
        )
    else:
        assert reported_message.is_channel_message is True
        topic_name = reported_message.topic_name()
        channel_id = reported_message.recipient.type_id
        channel_name = reported_message.recipient.label()
        channel_message_link = get_message_link_syntax(
            channel_id,
            channel_name,
            topic_name,
            reported_message.id,
        )
        report_header = format_report_heading(
            _(
                "{reporting_user_mention} reported a message sent by {reported_user_mention} at {reported_message_date_sent}."
            ),
            reporting_user_mention=reporting_user_mention,
            reported_user_mention=reported_user_mention,
            reported_message_date_sent=reported_message_date_sent,
        )

    content = report_header

    # Build report context and message preview block
    if reported_message.is_channel_message:
        original_message_string = format_report_heading(
            _("Original message at {channel_message_link}"),
            channel_message_link=channel_message_link,
        )
    else:
        direct_message_link = pm_message_url(
            realm,
            dict(
                id=reported_message.id,
                display_recipient=get_display_recipient(reported_message.recipient),
            ),
        )
        original_message_string = format_report_heading(
            _("[Original message]({direct_message_link})"), direct_message_link=direct_message_link
        )

    reported_message_content = truncate_content(
        reported_message.content, MAX_REPORT_MESSAGE_SNIPPET_LENGTH, "\n[message truncated]"
    )
    content += format_report_preview(
        report_reason, description, original_message_string, reported_message_content
    )

    topic_name = format_report_heading(_("{fullname} moderation"), fullname=reported_user.full_name)
    if moderation_request_channel.topics_policy == StreamTopicsPolicyEnum.empty_topic_only.value:
        topic_name = ""

    return internal_send_stream_message(
        sender=get_system_bot(settings.NOTIFICATION_BOT, moderation_request_channel.realm.id),
        stream=moderation_request_channel,
        topic_name=topic_name,
        content=content,
        acting_user=reporting_user,
    )


_rust_report_confirmation = load_native_contract(
    "ZULIP_RUST_REPORT_CONFIRMATION", "REPORT_CONFIRMATION_API"
)
_format_prepared_report_confirmation = cast(
    "Callable[[str, str, str], str | None] | None",
    getattr(_rust_report_confirmation, "format_prepared_report_confirmation", None),
)


def format_report_confirmation(message_url: str, report_reason: str | Promise) -> str:
    reason = str(report_reason).lower()
    template = _("You reported [a message]({message_url}) for {reason}.")
    native = _format_prepared_report_confirmation
    if native is not None:
        result = native(template, message_url, reason)
        if result is not None:
            return result
    return template.format(message_url=message_url, reason=reason)


def send_report_confirmation_dm(
    reporting_user: UserProfile,
    realm: Realm,
    reported_message: Message,
    report_type: str,
) -> None:
    if reported_message.is_channel_message:
        message_url = stream_message_url(
            realm=realm,
            message=dict(
                id=reported_message.id,
                stream_id=reported_message.recipient.type_id,
                display_recipient=reported_message.recipient.label(),
                topic=reported_message.topic_name(),
            ),
        )
    else:
        message_url = pm_message_url(
            realm,
            dict(
                id=reported_message.id,
                display_recipient=get_display_recipient(reported_message.recipient),
            ),
        )

    with override_language(reporting_user.default_language):
        content = format_report_confirmation(message_url, Realm.REPORT_MESSAGE_REASONS[report_type])

    internal_send_private_message(
        get_system_bot(settings.NOTIFICATION_BOT, realm.id),
        reporting_user,
        content,
    )

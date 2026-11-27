import encodings.aliases
import logging
import re
import secrets
import sys
from email.headerregistry import Address, AddressHeader
from email.message import EmailMessage
from email.message import Message as MIMEMessage
from email.utils import parseaddr
from re import Match
from typing import cast

from django.conf import settings
from django.db.models import Q
from django.utils.translation import gettext as _
from typing_extensions import override

from zerver.actions.message_send import (
    check_send_message,
    internal_send_group_direct_message,
    internal_send_private_message,
    internal_send_stream_message,
)
from zerver.lib.display_recipient import get_display_recipient
from zerver.lib.email_mirror_helpers import (
    ZulipEmailForwardError,
    ZulipEmailForwardUserError,
    decode_email_address,
    get_email_gateway_message_string_from_address,
)
from zerver.lib.exceptions import JsonableError, RateLimitedError
from zerver.lib.markdown import get_markdown_link_for_url
from zerver.lib.markdown.from_html import convert_html_to_markdown
from zerver.lib.message import normalize_body, truncate_content, truncate_topic
from zerver.lib.native_backend import load_native_contract
from zerver.lib.rate_limiter import RateLimitedObject
from zerver.lib.send_email import FromAddress
from zerver.lib.streams import access_stream_for_send_message
from zerver.lib.string_validation import is_character_printable
from zerver.lib.upload import upload_message_attachment
from zerver.models import (
    ChannelEmailAddress,
    Message,
    MissedMessageEmailAddress,
    Realm,
    Recipient,
    Stream,
    UserProfile,
)
from zerver.models.clients import get_client
from zerver.models.constants import MAX_TOPIC_NAME_LENGTH
from zerver.models.streams import StreamTopicsPolicyEnum, get_stream_by_id_in_realm
from zerver.models.users import get_system_bot
from zproject.backends import is_user_active

if sys.version_info < (3, 14):  # nocoverage
    # https://github.com/python/cpython/issues/62824
    encodings.aliases.aliases.update(
        {
            "iso_8859_8_i": "iso8859_8",
            "iso_8859_8_e": "iso8859_8",
        }
    )

logger = logging.getLogger(__name__)


def redact_email_address(error_message: str) -> str:
    if not settings.EMAIL_GATEWAY_EXTRA_PATTERN_HACK:
        domain = Address(addr_spec=settings.EMAIL_GATEWAY_PATTERN).domain
    else:
        # EMAIL_GATEWAY_EXTRA_PATTERN_HACK is of the form '@example.com'
        domain = settings.EMAIL_GATEWAY_EXTRA_PATTERN_HACK.removeprefix("@")

    def redact(address_match: Match[str]) -> str:
        email_address = address_match[0]
        # Annotate basic info about the address before scrubbing:
        if is_missed_message_address(email_address):
            annotation = " <Missed message address>"
        else:
            try:
                target_stream_id = decode_stream_email_address(email_address)[0].channel_id
                annotation = f" <Address to stream id: {target_stream_id}>"
            except ZulipEmailForwardError:
                annotation = " <Invalid address>"

        # Scrub the address from the message, to the form XXXXX@example.com:
        return "X" * len(address_match[1]) + address_match[2] + annotation

    return re.sub(rf"\b(\S*?)(@{re.escape(domain)})", redact, error_message)


def log_error(email_message: EmailMessage, error_message: str, to: str | None) -> None:
    recipient = to or "No recipient found"
    error_message = "Sender: {}\nTo: {}\n{}".format(
        email_message.get("From"), recipient, error_message
    )

    error_message = redact_email_address(error_message)
    logger.error(error_message)


# Temporary missed message addresses


def generate_missed_message_token() -> str:
    return "mm" + secrets.token_hex(16)


def is_missed_message_address(address: str) -> bool:
    try:
        msg_string = get_email_gateway_message_string_from_address(address)
    except ZulipEmailForwardError:
        return False

    return is_mm_32_format(msg_string)


def is_mm_32_format(msg_string: str | None) -> bool:
    """
    Missed message strings are formatted with a little "mm" prefix
    followed by a randomly generated 32-character string.
    """
    return msg_string is not None and msg_string.startswith("mm") and len(msg_string) == 34


def get_missed_message_token_from_address(address: str) -> str:
    msg_string = get_email_gateway_message_string_from_address(address)

    if not is_mm_32_format(msg_string):
        raise ZulipEmailForwardError("Could not parse missed message address")

    return msg_string


def get_usable_missed_message_address(address: str) -> MissedMessageEmailAddress:
    token = get_missed_message_token_from_address(address)
    try:
        mm_address = MissedMessageEmailAddress.objects.select_related(
            "user_profile",
            "user_profile__realm",
            "message",
            "message__sender",
            "message__recipient",
        ).get(email_token=token)
    except MissedMessageEmailAddress.DoesNotExist:
        raise ZulipEmailForwardError("Zulip notification reply address is invalid.")

    return mm_address


def create_missed_message_address(user_profile: UserProfile, message: Message) -> str:
    # If the email gateway isn't configured, we specify a reply
    # address, since there's no useful way for the user to reply into
    # Zulip.
    if settings.EMAIL_GATEWAY_PATTERN == "":
        return FromAddress.NOREPLY

    mm_address = MissedMessageEmailAddress.objects.create(
        message=message,
        user_profile=user_profile,
        email_token=generate_missed_message_token(),
    )
    return str(mm_address)


_rust_mirrored_assembly = load_native_contract(
    "ZULIP_RUST_PREPARED_MIRRORED_ASSEMBLY", "PREPARED_MIRRORED_ASSEMBLY_API"
)
_reference_mirrored_truncation = truncate_content


def _assemble_mirrored_email(preamble: str, body: str, postamble: str, max_length: int) -> str:
    truncation_message = "\n[message truncated]"
    assemble = getattr(_rust_mirrored_assembly, "assemble_prepared_mirrored_email", None)
    if callable(assemble) and truncate_content is _reference_mirrored_truncation:
        result = cast(
            "str | None", assemble(preamble, body, postamble, max_length, truncation_message)
        )
        if result is not None:
            return result
    # Reserve space for the attachments and preamble before cutting the body.
    body = truncate_content(body, max_length - len(preamble) - len(postamble), truncation_message)
    return preamble + body + postamble


def _finish_mirrored_body(body: str) -> str:
    empty_body = "(No email body)"
    finish = getattr(_rust_mirrored_assembly, "finish_prepared_mirrored_body", None)
    if callable(finish):
        result = cast("str | None", finish(body, empty_body))
        if result is not None:
            return result
    if not body.endswith("\n"):
        body += "\n"
    if not body.rstrip():
        return empty_body
    return body


def _format_mirrored_headers(sender: str | None, subject: str | None) -> str:
    format_headers = getattr(_rust_mirrored_assembly, "format_prepared_mirrored_headers", None)
    if callable(format_headers):
        result = cast("str | None", format_headers(sender, subject))
        if result is not None:
            return result
    preamble = ""
    if sender is not None:
        preamble = f"**From:** {sender}\n"
    if subject is not None:
        preamble += f"**Subject:** {subject}\n"
    if preamble:
        preamble += "\n"
    return preamble


def construct_zulip_body(
    message: EmailMessage,
    subject: str,
    realm: Realm,
    *,
    sender: UserProfile,
    show_sender: bool = False,
    include_quotes: bool = False,
    include_footer: bool = False,
    prefer_text: bool = True,
    subject_in_body: bool = False,
) -> str:
    body = extract_body(message, include_quotes, prefer_text)
    # Remove null characters, since Zulip will reject
    body = body.replace("\x00", "")
    if not include_footer:
        body = filter_footer(body)

    body = _finish_mirrored_body(body)
    from_address = str(message.get("From", "")) if show_sender else None
    preamble = _format_mirrored_headers(from_address, subject if subject_in_body else None)

    postamble = extract_and_upload_attachments(message, realm, sender)
    if postamble != "":
        postamble = "\n" + postamble

    return _assemble_mirrored_email(preamble, body, postamble, settings.MAX_MESSAGE_LENGTH)


## Sending the Zulip ##


def send_zulip(sender: UserProfile, stream: Stream, topic_name: str, content: str) -> None:
    internal_send_stream_message(
        sender,
        stream,
        truncate_topic(topic_name),
        normalize_body(content),
        email_gateway=True,
    )


def send_mm_reply_to_stream(
    user_profile: UserProfile, stream: Stream, topic_name: str, body: str
) -> None:
    try:
        check_send_message(
            sender=user_profile,
            client=get_client("Internal"),
            recipient_type_name="stream",
            message_to=[stream.id],
            topic_name=topic_name,
            message_content=body,
        )
    except JsonableError as error:
        error_message = _(
            "Error sending message to channel {channel_name} via message notification email reply:\n{error_message}"
        ).format(channel_name=stream.name, error_message=error.msg)
        internal_send_private_message(
            get_system_bot(settings.NOTIFICATION_BOT, user_profile.realm_id),
            user_profile,
            error_message,
        )


_rust_mirrored_mime_part = load_native_contract(
    "ZULIP_RUST_PREPARED_MIRRORED_MIME_PART", "PREPARED_MIRRORED_MIME_PART_API"
)
_select_prepared_mirrored_mime_part = getattr(
    _rust_mirrored_mime_part, "select_prepared_mirrored_mime_part", None
)


_rust_mirrored_mime_charset = load_native_contract(
    "ZULIP_RUST_PREPARED_MIRRORED_MIME_CHARSET", "PREPARED_MIRRORED_MIME_CHARSET_API"
)
_decode_prepared_mirrored_mime_charset = getattr(
    _rust_mirrored_mime_charset, "decode_prepared_mirrored_mime_charset", None
)


def _decode_mirrored_body_part(part: MIMEMessage) -> str:
    content = part.get_payload(decode=True)
    assert isinstance(content, bytes)
    charset = part.get_content_charset()
    if _decode_prepared_mirrored_mime_charset is not None:
        return _decode_prepared_mirrored_mime_charset(content, charset)
    if charset is None:
        # RFC 6657 defaults to US-ASCII when the part does not declare a charset.
        charset = "us-ascii"
    try:
        return content.decode(charset, errors="ignore")
    except LookupError:
        # Unknown charsets use the same fallback as missing charsets.
        return content.decode("us-ascii", errors="ignore")


def get_message_part_by_type(message: EmailMessage, content_type: str) -> str | None:
    if (
        _select_prepared_mirrored_mime_part is not None
        and type(message) is EmailMessage
        and type(content_type) is str
    ):
        return _select_prepared_mirrored_mime_part(
            message, content_type, _decode_mirrored_body_part
        )
    for part in message.walk():
        if part.get_content_type() == content_type:
            return _decode_mirrored_body_part(part)
    return None


_rust_mirrored_email_body = load_native_contract(
    "ZULIP_RUST_PREPARED_MIRRORED_EMAIL_BODY", "PREPARED_MIRRORED_EMAIL_BODY_API"
)
_select_prepared_mirrored_email_body = getattr(
    _rust_mirrored_email_body, "select_prepared_mirrored_email_body", None
)


def _stock_mirrored_body_preference(value: object) -> bool:
    return type(value) is bool


def extract_body(
    message: EmailMessage, include_quotes: bool = False, prefer_text: bool = True
) -> str:
    plaintext_content = extract_plaintext_body(message, include_quotes)
    html_content = extract_html_body(message, include_quotes)

    if (
        _select_prepared_mirrored_email_body is not None
        and (plaintext_content is None or type(plaintext_content) is str)
        and (html_content is None or type(html_content) is str)
        and _stock_mirrored_body_preference(prefer_text)
    ):
        body = _select_prepared_mirrored_email_body(plaintext_content, html_content, prefer_text)
        missing = body is None
        empty = not body
    else:
        body = None
        missing = plaintext_content is None and html_content is None
        empty = not missing and not plaintext_content and not html_content
    if missing:
        logger.warning("Content types: %s", [part.get_content_type() for part in message.walk()])
        raise ZulipEmailForwardUserError("Unable to find plaintext or HTML message body")
    if empty:
        raise ZulipEmailForwardUserError("Email has no nonempty body sections; ignoring.")
    if body is not None:
        return body

    if prefer_text:
        if plaintext_content:
            return plaintext_content
        else:
            assert html_content  # Needed for mypy. Ensured by the validating block above.
            return html_content
    else:
        if html_content:
            return html_content
        else:
            assert plaintext_content  # Needed for mypy. Ensured by the validating block above.
            return plaintext_content


talon_initialized = False


def extract_plaintext_body(message: EmailMessage, include_quotes: bool = False) -> str | None:
    import talon

    global talon_initialized
    if not talon_initialized:
        talon.init()
        talon_initialized = True

    plaintext_content = get_message_part_by_type(message, "text/plain")
    if plaintext_content is not None:
        if include_quotes:
            return plaintext_content
        else:
            return talon.quotations.extract_from_plain(plaintext_content)
    else:
        return None


def extract_html_body(message: EmailMessage, include_quotes: bool = False) -> str | None:
    import talon

    global talon_initialized
    if not talon_initialized:  # nocoverage
        talon.init()
        talon_initialized = True

    html_content = get_message_part_by_type(message, "text/html")
    if html_content is not None:
        if include_quotes:
            return convert_html_to_markdown(html_content)
        else:
            return convert_html_to_markdown(talon.quotations.extract_from_html(html_content))
    else:
        return None


_rust_mirrored_email_footer = load_native_contract(
    "ZULIP_RUST_PREPARED_MIRRORED_EMAIL_FOOTER", "PREPARED_MIRRORED_EMAIL_FOOTER_API"
)
_filter_prepared_mirrored_email_footer = getattr(
    _rust_mirrored_email_footer, "filter_prepared_mirrored_email_footer", None
)


def _strip_mirrored_email_footer(text: str) -> str:
    return re.split(r"^\s*--\s*$", text, maxsplit=1, flags=re.MULTILINE)[0].strip()


def filter_footer(text: str) -> str:
    if _filter_prepared_mirrored_email_footer is not None and type(text) is str:
        body = _filter_prepared_mirrored_email_footer(text, _strip_mirrored_email_footer)
        if body is not None:
            return body
    # Try to filter out obvious footers.
    possible_footers = [line for line in text.split("\n") if line.strip() == "--"]
    if len(possible_footers) != 1:
        # Be conservative and don't try to scrub content if there
        # isn't a trivial footer structure.
        return text

    return _strip_mirrored_email_footer(text)


def extract_and_upload_attachments(message: EmailMessage, realm: Realm, sender: UserProfile) -> str:
    attachment_links = []
    for part in message.walk():
        content_type = part.get_content_type()
        filename = part.get_filename()
        if filename:
            attachment = part.get_payload(decode=True)
            if isinstance(attachment, bytes):
                upload_url, filename = upload_message_attachment(
                    filename,
                    content_type,
                    attachment,
                    sender,
                    target_realm=realm,
                )
                formatted_link = get_markdown_link_for_url(filename, upload_url)
                attachment_links.append(formatted_link)
            else:
                logger.warning(
                    "Payload is not bytes (invalid attachment %s in message from %s).",
                    filename,
                    message.get("From"),
                )

    return "\n".join(attachment_links)


def decode_stream_email_address(email: str) -> tuple[ChannelEmailAddress, dict[str, bool]]:
    token, options = decode_email_address(email)

    try:
        channel_email_address = ChannelEmailAddress.objects.select_related(
            "channel", "sender", "creator", "realm"
        ).get(email_token=token)
    except ChannelEmailAddress.DoesNotExist:
        raise ZulipEmailForwardError("Bad stream token from email recipient " + email)

    return channel_email_address, options


def find_emailgateway_recipient(message: EmailMessage) -> str:
    # We can't use Delivered-To; if there is a X-Gm-Original-To
    # it is more accurate, so try to find the most-accurate
    # recipient list in descending priority order
    recipient_headers = [
        "X-Gm-Original-To",
        "Delivered-To",
        "Envelope-To",
        "Resent-To",
        "Resent-CC",
        "To",
        "CC",
    ]

    pattern_parts = [re.escape(part) for part in settings.EMAIL_GATEWAY_PATTERN.split("%s")]
    match_email_re = re.compile(r".*?".join(pattern_parts))

    for header_name in recipient_headers:
        for header_value in message.get_all(header_name, []):
            if isinstance(header_value, AddressHeader):
                emails = [addr.addr_spec for addr in header_value.addresses]
            else:
                emails = [parseaddr(str(header_value))[1]]

            for email in emails:
                if match_email_re.match(email):
                    return email

    raise ZulipEmailForwardError("Missing recipient in mirror email")


def strip_from_subject(subject: str) -> str:
    # strips RE and FWD from the subject
    # from: https://stackoverflow.com/questions/9153629/regex-code-for-removing-fwd-re-etc-from-email-subject
    reg = r"([\[\(] *)?\b(RE|AW|SV|FWD?) *(\[\d+\])?([-:;)\]][ :;\])-]*|$)|\]+ *$"
    stripped = re.sub(reg, "", subject, flags=re.IGNORECASE | re.MULTILINE)
    return stripped.strip()


def is_forwarded(subject: str) -> bool:
    # regex taken from strip_from_subject, we use it to detect various forms
    # of FWD at the beginning of the subject.
    reg = r"([\[\(] *)?\b(FWD?) *([-:;)\]][ :;\])-]*|$)|\]+ *$"
    return bool(re.match(reg, subject, flags=re.IGNORECASE))


_rust_mirrored_subject = load_native_contract(
    "ZULIP_RUST_PREPARED_MIRRORED_SUBJECT", "PREPARED_MIRRORED_SUBJECT_API"
)


def _prepare_stripped_mirrored_subject(
    subject: str, empty_topic_only: bool
) -> tuple[str, bool, bool]:
    prepare = getattr(_rust_mirrored_subject, "prepare_mirrored_subject", None)
    if callable(prepare):
        result = cast(
            "tuple[str, bool, bool] | None",
            prepare(subject, empty_topic_only, MAX_TOPIC_NAME_LENGTH),
        )
        if result is not None:
            return result

    # Remove disallowed characters rather than rejecting the entire email.
    subject = "".join(char for char in subject if is_character_printable(char))
    return (
        subject,
        not subject and not empty_topic_only,
        empty_topic_only or len(subject) > MAX_TOPIC_NAME_LENGTH,
    )


def check_access_for_channel_email_address(channel_email_address: ChannelEmailAddress) -> None:
    channel = channel_email_address.channel
    sender = channel_email_address.sender
    creator = channel_email_address.creator
    realm = channel_email_address.realm
    email_gateway_bot = get_system_bot(settings.EMAIL_GATEWAY_BOT, realm.id)

    if sender.id == email_gateway_bot.id and creator is not None:
        user_for_access_check = creator
    else:
        user_for_access_check = sender

    if not is_user_active(user_for_access_check):
        raise JsonableError(_("Sending user is not active. Ignoring this channel message email."))

    # Raises JsonableError on permission denied
    access_stream_for_send_message(user_for_access_check, channel, forwarder_user_profile=None)


def process_stream_message(to: str, message: EmailMessage) -> None:
    subject_header = message.get("Subject", "")

    channel_email_address, options = decode_stream_email_address(to)
    channel = channel_email_address.channel
    sender = channel_email_address.sender
    realm = channel_email_address.realm
    try:
        check_access_for_channel_email_address(channel_email_address)
    except JsonableError as e:
        logger.info("Failed to process email to %s (%s): %s", channel.name, realm.string_id, e)
        return

    # Don't remove quotations if message is forwarded, unless otherwise specified:
    if "include_quotes" not in options:
        options["include_quotes"] = is_forwarded(subject_header)

    stripped_subject = strip_from_subject(subject_header)
    empty_topic_only = channel.topics_policy == StreamTopicsPolicyEnum.empty_topic_only.value
    subject, use_default_topic, subject_in_body = _prepare_stripped_mirrored_subject(
        stripped_subject, empty_topic_only
    )
    if empty_topic_only:
        topic = ""
    elif use_default_topic:
        topic = _("Email with no subject")
    else:
        topic = subject

    if subject_in_body:
        options["subject_in_body"] = True

    body = construct_zulip_body(message, subject, realm, sender=sender, **options)
    send_zulip(sender, channel, topic, body)
    logger.info(
        "Successfully processed email to %s (%s)",
        channel.name,
        realm.string_id,
    )


def process_missed_message(to: str, message: EmailMessage) -> None:
    auto_submitted = message.get("Auto-Submitted", "")
    if auto_submitted in ("auto-replied", "auto-generated"):
        logger.info("Dropping %s message from %s", auto_submitted, message.get("From"))
        return

    mm_address = get_usable_missed_message_address(to)
    mm_address.increment_times_used()

    user_profile = mm_address.user_profile
    topic_name = mm_address.message.topic_name()
    recipient = mm_address.message.recipient

    if not is_user_active(user_profile):
        logger.warning("Sending user is not active. Ignoring this message notification email.")
        return

    body = construct_zulip_body(message, topic_name, user_profile.realm, sender=user_profile)

    if recipient.type == Recipient.STREAM:
        stream = get_stream_by_id_in_realm(recipient.type_id, user_profile.realm)
        send_mm_reply_to_stream(user_profile, stream, topic_name, body)
        recipient_str = stream.name
    elif recipient.type == Recipient.DIRECT_MESSAGE_GROUP:
        display_recipient = get_display_recipient(recipient)
        # Drop members who have been deactivated, matching the check in
        # validate_recipient_user_profiles. The web app blocks composing
        # to such a group entirely, but the email gateway can receive
        # replies to notification emails that predate the deactivation.
        user_ids = [user_dict["id"] for user_dict in display_recipient]
        emails = list(
            UserProfile.objects.filter(id__in=user_ids)
            .filter(Q(is_active=True) | Q(is_mirror_dummy=True))
            .values_list("email", flat=True)
        )
        if len(emails) <= 1:
            # Everyone but the sender (whom we verified active above)
            # has been deactivated; there is nobody left to receive
            # the reply.
            logger.info(
                "Dropping message notification email reply from user %s to a group direct message with no active recipients",
                user_profile.id,
            )
            return
        recipient_str = ", ".join(emails)
        internal_send_group_direct_message(user_profile.realm, user_profile, body, emails=emails)
    else:
        raise AssertionError("Invalid recipient type!")

    logger.info(
        "Successfully processed email from user %s to %s",
        user_profile.id,
        recipient_str,
    )


def process_message(message: EmailMessage, rcpt_to: str | None = None) -> None:
    to: str | None = None

    try:
        if rcpt_to is not None:
            to = rcpt_to
        else:
            to = find_emailgateway_recipient(message)

        if is_missed_message_address(to):
            process_missed_message(to, message)
        else:
            process_stream_message(to, message)
    except ZulipEmailForwardUserError as e:
        # TODO: notify sender of error, retry if appropriate.
        logger.info(e.args[0])
    except ZulipEmailForwardError as e:
        log_error(message, e.args[0], to)


def validate_to_address(address: str, rate_limit: bool = True) -> None:
    if is_missed_message_address(address):
        mm_address = get_usable_missed_message_address(address)
        if not is_user_active(mm_address.user_profile):
            raise JsonableError(
                _("Sending user is not active. Ignoring this message notification email.")
            )
        if mm_address.message.recipient.type == Recipient.STREAM:
            # ACL's on DMs are harder to apply simply, so we
            # just check channel messages.
            access_stream_for_send_message(
                mm_address.user_profile,
                get_stream_by_id_in_realm(
                    mm_address.message.recipient.type_id,
                    mm_address.user_profile.realm,
                ),
                forwarder_user_profile=None,
            )
    else:
        channel_email = decode_stream_email_address(address)[0]
        if rate_limit:
            # Only channel email addresses are rate-limited, since
            # they are likely to be used as the destination for
            # mails from automated systems.
            rate_limit_mirror_by_realm(channel_email.realm)
        check_access_for_channel_email_address(channel_email)


# Email mirror rate limiter code:
class RateLimitedRealmMirror(RateLimitedObject):
    def __init__(self, realm: Realm) -> None:
        self.realm = realm
        super().__init__()

    @override
    def key(self) -> str:
        return f"{type(self).__name__}:{self.realm.string_id}"

    @override
    def rules(self) -> list[tuple[int, int]]:
        return settings.RATE_LIMITING_MIRROR_REALM_RULES


def rate_limit_mirror_by_realm(recipient_realm: Realm) -> None:
    ratelimited, secs_to_freedom = RateLimitedRealmMirror(recipient_realm).rate_limit()

    if ratelimited:
        raise RateLimitedError(secs_to_freedom)

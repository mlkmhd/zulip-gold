# See https://zulip.readthedocs.io/en/latest/subsystems/notifications.html

import base64
import logging
import os
import re
import urllib.parse
import zoneinfo
from collections import defaultdict
from collections.abc import Callable, Iterable
from dataclasses import dataclass
from datetime import datetime, timedelta
from email.headerregistry import Address
from email.utils import format_datetime as email_format_datetime
from typing import Any, cast

import lxml.html
from bs4 import BeautifulSoup
from django.conf import settings
from django.contrib.auth import get_backends
from django.utils.timezone import get_current_timezone_name as timezone_get_current_timezone_name
from django.utils.timezone import now as timezone_now
from django.utils.translation import gettext as _
from django.utils.translation import override as override_language
from lxml.html import builder as e
from markupsafe import Markup

from confirmation.models import one_click_unsubscribe_link
from zerver.lib.display_recipient import get_display_recipient
from zerver.lib.markdown.fenced_code import FENCE_RE
from zerver.lib.message import bulk_access_messages
from zerver.lib.message_cache import MessageDict
from zerver.lib.native_backend import load_native_contract
from zerver.lib.notification_data import get_mentioned_user_group
from zerver.lib.queue import queue_event_on_commit
from zerver.lib.send_email import FromAddress, send_future_email
from zerver.lib.soft_deactivation import soft_reactivate_if_personal_notification
from zerver.lib.tex import change_katex_to_raw_latex
from zerver.lib.timestamp import format_datetime_to_string
from zerver.lib.timezone import canonicalize_timezone
from zerver.lib.topic import get_topic_display_name, get_topic_resolution_and_bare_name
from zerver.lib.url_encoding import (
    direct_message_group_narrow_url,
    message_link_url,
    stream_narrow_url,
    topic_narrow_url,
)
from zerver.models import Message, Realm, Recipient, Stream, UserMessage, UserProfile
from zerver.models.messages import get_context_for_message
from zerver.models.scheduled_jobs import NotificationTriggers
from zerver.models.users import get_user_profile_by_id


@dataclass
class FormattedText:
    plain: str
    html: Markup


@dataclass
class SenderPayload:
    sender: str
    content: list[FormattedText]


@dataclass
class MessageListPayload:
    senders: list[SenderPayload]
    header: FormattedText | None = None


logger = logging.getLogger(__name__)

_rust_email_plain_prefix = load_native_contract(
    "ZULIP_RUST_EMAIL_PLAIN_PREFIX", "EMAIL_PLAIN_PREFIX_API"
)


_rust_email_plain_spoilers = load_native_contract(
    "ZULIP_RUST_EMAIL_PLAIN_SPOILERS", "EMAIL_PLAIN_SPOILER_API"
)
_original_email_fence = FENCE_RE

_rust_notification_sender_text = load_native_contract(
    "ZULIP_RUST_NOTIFICATION_SENDER_TEXT", "REPORT_HEADING_API"
)
_format_prepared_notification_sender = getattr(
    _rust_notification_sender_text, "format_prepared_report_heading", None
)
_rust_missed_group_email_title = load_native_contract(
    "ZULIP_RUST_MISSED_GROUP_EMAIL_TITLE", "PREPARED_MISSED_GROUP_EMAIL_TITLE_API"
)
_format_missed_group_email_title = getattr(
    _rust_missed_group_email_title, "format_prepared_missed_group_email_title", None
)

_rust_missed_email_bucket = load_native_contract(
    "ZULIP_RUST_MISSED_EMAIL_BUCKET", "PREPARED_MISSED_EMAIL_BUCKET_API"
)
_bucket_prepared_missed_email_messages = getattr(
    _rust_missed_email_bucket, "bucket_prepared_missed_email_messages", None
)
_order_prepared_missed_email_buckets = getattr(
    _rust_missed_email_bucket, "order_prepared_missed_email_buckets", None
)
_deduplicate_prepared_missed_email_bucket = getattr(
    _rust_missed_email_bucket, "deduplicate_prepared_missed_email_bucket", None
)
_summarize_prepared_missed_email_flags = getattr(
    _rust_missed_email_bucket, "summarize_prepared_missed_email_flags", None
)
_collect_prepared_missed_email_senders = getattr(
    _rust_missed_email_bucket, "collect_prepared_missed_email_senders", None
)

_rust_email_date_order = load_native_contract(
    "ZULIP_RUST_NOTIFICATION_DATE_ORDER", "PREPARED_NOTIFICATION_DATE_ORDER_API"
)
_rust_email_sender_blocks = load_native_contract(
    "ZULIP_RUST_EMAIL_SENDER_BLOCKS", "EMAIL_SENDER_BLOCKS_API"
)
_rust_email_emoji_source = load_native_contract(
    "ZULIP_RUST_EMAIL_EMOJI_SOURCE", "EMAIL_EMOJI_SOURCE_API"
)
_rust_email_emoji_spans = load_native_contract(
    "ZULIP_RUST_EMAIL_EMOJI_SPANS", "EMAIL_EMOJI_SPANS_API"
)
_rust_email_custom_emoji = load_native_contract(
    "ZULIP_RUST_EMAIL_CUSTOM_EMOJI", "EMAIL_CUSTOM_EMOJI_API"
)
_rust_email_utc_stamp = load_native_contract(
    "ZULIP_RUST_EMAIL_UTC_STAMP", "PREPARED_EMAIL_UTC_STAMP_API"
)
_reference_email_datetime = datetime
_rust_email_local_time = load_native_contract(
    "ZULIP_RUST_PREPARED_EMAIL_LOCAL_TIME", "PREPARED_EMAIL_LOCAL_TIME_API"
)
_localize_prepared_email_times = getattr(
    _rust_email_local_time, "localize_prepared_email_times", None
)
_rust_email_spoiler_label = load_native_contract(
    "ZULIP_RUST_PREPARED_EMAIL_SPOILER_LABEL", "PREPARED_EMAIL_SPOILER_LABEL_API"
)
_append_prepared_email_spoiler_label = getattr(
    _rust_email_spoiler_label, "append_prepared_email_spoiler_label", None
)
_rust_email_sender_html = load_native_contract(
    "ZULIP_RUST_PREPARED_EMAIL_SENDER_HTML", "PREPARED_EMAIL_SENDER_HTML_API"
)
_prepend_prepared_email_sender_html = getattr(
    _rust_email_sender_html, "prepend_prepared_email_sender_html", None
)
_rust_email_digest_header = load_native_contract(
    "ZULIP_RUST_PREPARED_EMAIL_DIGEST_HEADER", "PREPARED_EMAIL_DIGEST_HEADER_API"
)
_format_prepared_email_digest_header = getattr(
    _rust_email_digest_header, "format_prepared_email_digest_header", None
)
_rust_email_plain_body = load_native_contract(
    "ZULIP_RUST_PREPARED_EMAIL_PLAIN_BODY", "PREPARED_EMAIL_PLAIN_BODY_API"
)
_format_prepared_email_plain_body = getattr(
    _rust_email_plain_body, "format_prepared_email_plain_body", None
)
_rust_email_html_body = load_native_contract(
    "ZULIP_RUST_PREPARED_EMAIL_HTML_BODY", "PREPARED_EMAIL_HTML_BODY_API"
)
_format_prepared_email_html_body = getattr(
    _rust_email_html_body, "format_prepared_email_html_body", None
)
_rust_onboarding_email_delay = load_native_contract(
    "ZULIP_RUST_ONBOARDING_EMAIL_DELAY", "ONBOARDING_EMAIL_DELAY_API"
)


_rust_email_inline_image_links = load_native_contract(
    "ZULIP_RUST_EMAIL_INLINE_IMAGE_LINKS", "EMAIL_INLINE_IMAGE_LINKS_API"
)
_replace_prepared_email_inline_images = getattr(
    _rust_email_inline_image_links, "replace_prepared_email_inline_images", None
)


_rust_email_image_previews = load_native_contract(
    "ZULIP_RUST_EMAIL_IMAGE_PREVIEWS", "EMAIL_IMAGE_PREVIEWS_API"
)
_replace_prepared_email_image_previews = getattr(
    _rust_email_image_previews, "replace_prepared_email_image_previews", None
)


_rust_email_narrow_display_links = load_native_contract(
    "ZULIP_RUST_EMAIL_NARROW_DISPLAY_LINKS", "EMAIL_NARROW_DISPLAY_LINKS_API"
)
_expand_prepared_email_narrow_links = getattr(
    _rust_email_narrow_display_links, "expand_prepared_email_narrow_links", None
)


def relative_to_full_url(fragment: lxml.html.HtmlElement, base_url: str) -> None:
    # We handle narrow URLs separately because of two reasons:
    # 1: 'lxml' seems to be having an issue in dealing with URLs that begin
    # `#` due to which it doesn't add a `/` before joining the base_url to
    # the relative URL.
    # 2: We also need to update the title attribute in the narrow links which
    # is not possible with `make_links_absolute()`.
    if _expand_prepared_email_narrow_links is not None:
        _expand_prepared_email_narrow_links(
            fragment,
            lambda link: re.match(r"/?#narrow/", link) is not None,
            lambda link: re.sub(r"^/?#narrow/", base_url + "/#narrow/", link),
        )
    else:
        for link_info in fragment.iterlinks():
            elem, attrib, link, _pos = link_info
            match = re.match(r"/?#narrow/", link)
            if attrib is not None and match is not None:
                link = re.sub(r"^/?#narrow/", base_url + "/#narrow/", link)
                elem.set(attrib, link)
                # Only manually linked narrow URLs have title attribute set.
                if elem.get("title") is not None:
                    elem.set("title", link)

    # Because we were parsed with fragment_fromstring, we are
    # guaranteed there is a top-level <div>, and the original
    # top-level contents are within that.
    if _replace_prepared_email_image_previews is not None:
        _replace_prepared_email_image_previews(fragment, lambda: e.A)
    elif len(fragment) == 1 and fragment[0].get("class") == "message_inline_image":
        # The next block handles most inline images, but for messages
        # where the entire Markdown input was just the URL of an image
        # (i.e. the entire body is a message_inline_image object), the
        # entire message body will be that image element; here, we need a
        # more drastic edit to the content.
        inner = fragment[0]
        a = inner.find("a")
        assert a is not None
        image_link = a.attrib["href"]
        image_title = a.get("title")
        title_attr = {} if image_title is None else {"title": image_title}
        inner.clear()
        inner.tag = "p"
        inner.append(e.A(image_link, href=image_link, target="_blank", **title_attr))
    else:
        # Inline images can't be displayed in the emails as the request
        # from the mail server can't be authenticated because it has no
        # user_profile object linked to it. So we scrub the inline image
        # container.
        inline_image_containers = fragment.find_class("message_inline_image")
        for container in inline_image_containers:
            container.drop_tree()

    # `![alt](url)` markdown produces a bare <img class="inline-image">.
    # These images can't be displayed in the emails as the request
    # from the mail server can't be authenticated.
    # We replace each <img> with a link to the original upload.
    if _replace_prepared_email_inline_images is not None:
        _replace_prepared_email_inline_images(
            fragment,
            lambda src: urllib.parse.unquote(os.path.basename(src)),
            lambda text, src: e.A(text, href=src, target="_blank"),
        )
    else:
        for img in fragment.cssselect("img.inline-image"):
            original_src = img.get("data-original-src")
            assert original_src is not None
            link_text = img.get("alt") or urllib.parse.unquote(os.path.basename(original_src))
            new_a = e.A(link_text, href=original_src, target="_blank")
            new_a.tail = img.tail
            parent = img.getparent()
            assert parent is not None
            parent.replace(img, new_a)

    fragment.make_links_absolute(base_url)


def _email_emoji_code(classes: str) -> str:
    native = getattr(_rust_email_emoji_source, "extract_email_emoji_code", None)
    if callable(native):
        result = cast("str | None", native(classes))
        if result is not None:
            return result
    match = re.search(r"emoji-(?P<emoji_code>\S+)", classes)
    assert match is not None
    return match.group("emoji_code")


def _email_emoji_image_source(static_url: str | None, emojiset: str, emoji_code: str) -> str:
    native = getattr(_rust_email_emoji_source, "format_email_emoji_source", None)
    if callable(native):
        result = cast("str | None", native(static_url, emojiset, emoji_code))
        if result is not None:
            return result
    return f"{static_url}generated/emoji/images-{emojiset}-64/{emoji_code}.png"


def fix_emojis(fragment: lxml.html.HtmlElement, emojiset: str) -> None:
    build_prepared = getattr(_rust_email_emoji_spans, "build_prepared_email_emoji_image", None)

    def image_source(emoji_code: str) -> str:
        # Use an unhashed path so references still work after a static cache refresh.
        return _email_emoji_image_source(settings.STATIC_URL, emojiset, emoji_code)

    def make_emoji_img_elem(emoji_span_elem: lxml.html.HtmlElement) -> lxml.html.HtmlElement:
        if callable(build_prepared):
            return cast(
                lxml.html.HtmlElement,
                build_prepared(emoji_span_elem, _email_emoji_code, image_source, e.IMG),
            )
        emoji_code = _email_emoji_code(emoji_span_elem.attrib["class"])
        emoji_name = emoji_span_elem.attrib["title"]
        alt_code = emoji_span_elem.text
        assert alt_code is not None
        image_url = image_source(emoji_code)
        img_elem = e.IMG(
            alt=alt_code,
            src=image_url,
            title=emoji_name,
            # We specify dimensions with these attributes, rather than
            # CSS, because Outlook doesn't support these CSS properties.
            height="20",
            width="20",
        )
        img_elem.tail = emoji_span_elem.tail
        return img_elem

    replace_spans = getattr(_rust_email_emoji_spans, "replace_email_emoji_spans", None)
    if replace_spans is not None:
        replace_spans(fragment, make_emoji_img_elem)
    else:
        for elem in fragment.cssselect("span.emoji"):
            parent = elem.getparent()
            assert parent is not None
            img_elem = make_emoji_img_elem(elem)
            parent.replace(elem, img_elem)

    size_emoji = getattr(_rust_email_custom_emoji, "size_email_custom_emoji", None)
    if size_emoji is not None:
        size_emoji(fragment)
    else:
        for realm_emoji in fragment.cssselect("img.emoji"):
            del realm_emoji.attrib["class"]
            # See above note about Outlook.
            realm_emoji.set("height", "20")
            realm_emoji.set("width", "20")


def fix_spoilers_in_html(fragment: lxml.html.HtmlElement, language: str) -> None:
    with override_language(language):
        spoiler_title: str = _("Open Zulip to see the spoiler content")
    spoilers = fragment.find_class("spoiler-block")
    for spoiler in spoilers:
        header = spoiler.find_class("spoiler-header")[0]
        spoiler_content = spoiler.find_class("spoiler-content")[0]
        if _append_prepared_email_spoiler_label is not None:
            _append_prepared_email_spoiler_label(
                header,
                lambda: e.P(),  # noqa: PLW0108  # Resolve the constructor only if needed.
                lambda: e.SPAN(
                    f"({spoiler_title})", **e.CLASS("spoiler-title"), title=spoiler_title
                ),
            )
        else:
            header_content = header.find("p")
            if header_content is None:
                header_content = e.P()
                header.append(header_content)
            else:
                rear = header_content[-1] if len(header_content) else header_content
                rear.tail = (rear.tail or "") + " "
            span_elem = e.SPAN(
                f"({spoiler_title})", **e.CLASS("spoiler-title"), title=spoiler_title
            )
            header_content.append(span_elem)
        # The Rust formatter receives only the heading. The existing
        # Python steps still select and remove the hidden body.
        header.drop_tag()
        spoiler_content.drop_tree()


def fix_spoilers_in_text(content: str, language: str) -> str:
    with override_language(language):
        spoiler_title: str = _("Open Zulip to see the spoiler content")
    redact = getattr(_rust_email_plain_spoilers, "redact_prepared_email_plaintext_spoilers", None)
    if callable(redact) and FENCE_RE is _original_email_fence:
        result = redact(content, spoiler_title, FENCE_RE.match)
        if result is not None:
            return cast(str, result)

    lines = content.split("\n")
    output = []
    open_fence = None
    for line in lines:
        m = FENCE_RE.match(line)
        if m:
            fence = m.group("fence")
            lang: str | None = m.group("lang")
            if lang == "spoiler":
                open_fence = fence
                output.append(line)
                output.append(f"({spoiler_title})")
            elif fence == open_fence:
                open_fence = None
                output.append(line)
        elif not open_fence:
            output.append(line)
    return "\n".join(output)


def _parse_email_display_stamp(value: str) -> datetime:
    parse_native = getattr(_rust_email_utc_stamp, "parse_prepared_email_utc_stamp", None)
    if callable(parse_native) and datetime is _reference_email_datetime:
        parsed = cast("datetime | None", parse_native(value, datetime))
        if parsed is not None:
            return parsed
    return datetime.fromisoformat(value)


def convert_time_to_local_timezone(fragment: lxml.html.HtmlElement, user: UserProfile) -> None:
    user_tz = user.timezone or timezone_get_current_timezone_name()
    if _localize_prepared_email_times is not None:
        # Keep the Python datetime, locale and warning behavior, including
        # their original order and evaluation only for a present timestamp.
        _localize_prepared_email_times(
            fragment,
            _parse_email_display_stamp,
            lambda: zoneinfo.ZoneInfo(canonicalize_timezone(user_tz)),
            lambda local_time: format_datetime_to_string(local_time, user.twenty_four_hour_time),
            lambda value, error: logger.warning(
                "Failed to convert time element '%s': %s", value, error
            ),
        )
        return
    time_elements = fragment.findall(".//time")

    for time_elem in time_elements:
        datetime_str = time_elem.get("datetime")
        if not datetime_str:
            # We expect there to always be a datetime attribute.
            continue  # nocoverage
        try:
            dt_utc = _parse_email_display_stamp(datetime_str)
            dt_local = dt_utc.astimezone(zoneinfo.ZoneInfo(canonicalize_timezone(user_tz)))
            formatted_time = format_datetime_to_string(dt_local, user.twenty_four_hour_time)
            time_elem.text = formatted_time
        except Exception as e:
            logger.warning("Failed to convert time element '%s': %s", datetime_str, e)
            continue


def add_quote_prefix_in_text(content: str) -> str:
    """
    We add quote prefix ">" to each line of the message in plain text
    format, such that email clients render the message as quote.
    """
    if _rust_email_plain_prefix is not None:
        quote_native = getattr(_rust_email_plain_prefix, "quote_prepared_email_plaintext", None)
        if callable(quote_native):
            result = cast("str | None", quote_native(content))
            if result is not None:
                return result

    lines = content.split("\n")
    output = []
    for line in lines:
        quoted_line = f"> {line}"
        output.append(quoted_line)
    return "\n".join(output)


def get_channel_privacy_icon(channel: Stream) -> str:
    """
    Return the relevant icon for given channel.
    """
    # TODO: Implement emoji icons (🔒, 🌍, etc.) here.
    #       Emojis were approved in #design > digest email design; when working
    #       on this, include comments to keep this logic consistent with the
    #       web app and avoid future drift.

    return "#"


_plaintext_url_backend = load_native_contract(
    "ZULIP_RUST_EMAIL_PLAINTEXT_URLS", "EMAIL_PLAINTEXT_URLS_API"
)
_reference_plaintext_re_sub = re.sub


def _format_plaintext_message_urls(content: str, realm_url: str) -> str:
    native = getattr(_plaintext_url_backend, "format_prepared_email_plaintext_urls", None)
    if callable(native) and re.sub is _reference_plaintext_re_sub:
        formatted = cast("str | None", native(content, realm_url))
        if formatted is not None:
            return formatted
    # The less restrictive plaintext match intentionally differs from HTML.
    content = re.sub(r"\[(\S*)\]\((\S*)\)", r"\2", content)
    return re.sub(r"/user_uploads/(\S*)", realm_url + r"/user_uploads/\1", content)


def render_message_html_with_sender(message_html: str, sender: str) -> Markup:
    message_soup = BeautifulSoup(message_html, "html.parser")
    sender_name_soup = BeautifulSoup(
        Markup("<b>{sender}</b>: ").format(sender=sender), "html.parser"
    )
    if _prepend_prepared_email_sender_html is not None:
        _prepend_prepared_email_sender_html(message_soup, sender_name_soup)
    else:
        first_tag = message_soup.find()
        if first_tag and first_tag.name == "div":
            first_tag = first_tag.find()
        if first_tag and first_tag.name == "p":
            first_tag.insert(0, sender_name_soup)
        else:
            message_soup.insert(0, sender_name_soup)
    return Markup(BeautifulSoup.decode(message_soup))


def render_email_digest_header(
    topic_name: str,
    topic_display_name: str,
    channel_privacy_icon: str,
    channel_name: str,
    narrow_link: str,
    get_stream_link: Callable[[], str],
) -> FormattedText:
    if _format_prepared_email_digest_header is not None:
        header, header_html = _format_prepared_email_digest_header(
            topic_name,
            topic_display_name,
            channel_privacy_icon,
            channel_name,
            narrow_link,
            get_stream_link,
            Markup,
        )
        return FormattedText(plain=header, html=header_html)

    header = f"{channel_privacy_icon}{channel_name} > {topic_display_name}"
    topic_html: Markup = Markup.escape(topic_display_name)
    if topic_name == "":
        topic_html = Markup("<span class='empty-topic-display'>{topic_html}</span>").format(
            topic_html=topic_html,
        )
    stream_link = get_stream_link()
    header_html = Markup(
        "<a href='{stream_link}'>{channel_privacy_icon}{channel_name}</a> &gt; <a href='{narrow_link}'>{topic_html}</a>"
    ).format(
        stream_link=stream_link,
        channel_privacy_icon=channel_privacy_icon,
        channel_name=channel_name,
        narrow_link=narrow_link,
        topic_html=topic_html,
    )
    return FormattedText(plain=header, html=header_html)


def render_email_plain_body(message: Message, user: UserProfile) -> str:
    if _format_prepared_email_plain_body is not None:
        return cast(
            str,
            _format_prepared_email_plain_body(
                lambda: _format_plaintext_message_urls(message.content, user.realm.url),
                lambda plain: fix_spoilers_in_text(plain, user.default_language),
                add_quote_prefix_in_text,
            ),
        )

    plain = _format_plaintext_message_urls(message.content, user.realm.url)
    plain = fix_spoilers_in_text(plain, user.default_language)
    return add_quote_prefix_in_text(plain)


def render_email_html_body(message: Message, user: UserProfile) -> Markup:
    def make_fragment() -> lxml.html.HtmlElement:
        assert message.rendered_content is not None
        return lxml.html.fragment_fromstring(message.rendered_content, create_parent=True)

    def render(fragment: lxml.html.HtmlElement) -> Markup:
        return Markup(lxml.html.tostring(fragment, encoding="unicode"))

    if _format_prepared_email_html_body is not None:
        return cast(
            Markup,
            _format_prepared_email_html_body(
                make_fragment,
                (
                    lambda fragment: relative_to_full_url(fragment, user.realm.url),
                    lambda fragment: fix_emojis(fragment, user.emojiset),
                    lambda fragment: fix_spoilers_in_html(fragment, user.default_language),
                    change_katex_to_raw_latex,
                    lambda fragment: convert_time_to_local_timezone(fragment, user),
                ),
                render,
            ),
        )

    fragment = make_fragment()
    relative_to_full_url(fragment, user.realm.url)
    fix_emojis(fragment, user.emojiset)
    fix_spoilers_in_html(fragment, user.default_language)
    change_katex_to_raw_latex(fragment)
    convert_time_to_local_timezone(fragment, user)
    return render(fragment)


def _order_notification_messages(messages: list[Message]) -> None:
    order = getattr(_rust_email_date_order, "order_prepared_notification_dates", None)
    if callable(order) and type(messages) is list:
        dates = [
            message.__dict__.get("date_sent") if type(message) is Message else None
            for message in messages
        ]
        indices = cast("list[int] | None", order(dates))
        if indices is not None:
            messages[:] = [messages[index] for index in indices]
            return
    messages.sort(key=lambda message: message.date_sent)


def _email_sender_label(message: Message) -> str:
    native = getattr(_rust_email_sender_blocks, "select_prepared_email_sender_label", None)
    if callable(native):
        return cast(
            str,
            native(
                message, Recipient.STREAM, Recipient.DIRECT_MESSAGE_GROUP, get_display_recipient
            ),
        )
    if message.recipient.type == Recipient.STREAM:
        return message.sender.full_name
    if (
        message.recipient.type == Recipient.DIRECT_MESSAGE_GROUP
        and len(get_display_recipient(message.recipient)) > 2
    ):
        return message.sender.full_name
    return ""


def build_message_list(
    user: UserProfile,
    messages: list[Message],
    stream_id_map: dict[int, Stream] | None = None,  # only needs id, name
) -> MessageListPayload:
    """
    Builds the message list object for the message notification email and
    digest email template. All `messages` share the same recipient (and topic).
    """

    def prepend_sender_to_message(
        message_plain: str, message_html: Markup, sender: str
    ) -> tuple[str, Markup]:
        decorated_plain = None
        if _rust_email_plain_prefix is not None:
            prepend_native = getattr(
                _rust_email_plain_prefix, "prepend_prepared_email_plaintext_sender", None
            )
            if callable(prepend_native):
                decorated_plain = cast("str | None", prepend_native(message_plain, sender))
        message_plain = (
            f"{sender}:\n{message_plain}" if decorated_plain is None else decorated_plain
        )
        return message_plain, render_message_html_with_sender(message_html, sender)

    def build_message_payload(message: Message, sender: str | None = None) -> FormattedText:
        plain = render_email_plain_body(message, user)

        html = render_email_html_body(message, user)
        if sender:
            plain, html = prepend_sender_to_message(plain, html, sender)
        return FormattedText(plain=plain, html=html)

    def build_sender_payload(message: Message) -> SenderPayload:
        sender = _email_sender_label(message)
        return SenderPayload(sender=sender, content=[build_message_payload(message, sender)])

    def digest_block_header(message: Message) -> FormattedText:
        assert message.recipient.type == Recipient.STREAM
        stream_id = message.recipient.type_id
        assert stream_id_map is not None
        assert stream_id in stream_id_map
        stream = stream_id_map[stream_id]
        topic_name = message.topic_name()
        topic_display_name = get_topic_display_name(topic_name, user.default_language)
        narrow_link = topic_narrow_url(
            realm=user.realm,
            stream=stream,
            topic_name=topic_name,
        )
        channel_privacy_icon = get_channel_privacy_icon(stream)
        return render_email_digest_header(
            topic_name,
            topic_display_name,
            channel_privacy_icon,
            stream.name,
            narrow_link,
            lambda: stream_narrow_url(user.realm, stream),
        )

    assert len(messages) > 0
    recipients = {(message.recipient_id, message.topic_name().lower()) for message in messages}
    assert len(recipients) == 1, f"Unexpectedly multiple recipients: {recipients!r}"
    _order_notification_messages(messages)

    sender_block = [build_sender_payload(messages[0])]
    messages_to_render = MessageListPayload(senders=sender_block)

    if stream_id_map:
        # Needed only for digest emails
        messages_to_render.header = digest_block_header(messages[0])

    group = getattr(_rust_email_sender_blocks, "group_prepared_email_sender_blocks", None)
    if callable(group):
        group(
            messages[1:],
            sender_block,
            _email_sender_label,
            build_message_payload,
            build_sender_payload,
        )
        return messages_to_render

    for message in messages[1:]:
        sender = _email_sender_label(message)
        # Same message sender, collapse again using object attributes
        if sender_block[-1].sender == sender:
            sender_block[-1].content.append(build_message_payload(message))
        else:
            # Start a new sender block
            sender_block.append(build_sender_payload(message))

    return messages_to_render


def message_content_allowed_in_missedmessage_emails(user_profile: UserProfile) -> bool:
    return (
        user_profile.realm.message_content_allowed_in_email_notifications
        and user_profile.message_content_in_email_notifications
    )


def include_realm_name_in_missedmessage_emails_subject(user_profile: UserProfile) -> bool:
    # Determines whether to include the realm name in the subject line
    # of missedmessage email notifications, based on the user's
    # realm_name_in_email_notifications_policy settings and whether the
    # user's delivery_email is associated with other active realms.
    if (
        user_profile.realm_name_in_email_notifications_policy
        == UserProfile.REALM_NAME_IN_EMAIL_NOTIFICATIONS_POLICY_AUTOMATIC
    ):
        return (
            UserProfile.objects.filter(
                delivery_email=user_profile.delivery_email,
                is_active=True,
                is_bot=False,
                realm__deactivated=False,
            )
            .exclude(id=user_profile.id)
            .exists()
        )
    return (
        user_profile.realm_name_in_email_notifications_policy
        == UserProfile.REALM_NAME_IN_EMAIL_NOTIFICATIONS_POLICY_ALWAYS
    )


_email_thread_id_backend = load_native_contract("ZULIP_RUST_EMAIL_THREAD_ID", "EMAIL_THREAD_ID_API")
_format_prepared_email_thread_id = getattr(
    _email_thread_id_backend, "format_prepared_email_thread_id", None
)


def prepare_synthetic_root_message_id(
    recipient_type: int,
    recipient_id: int,
    *,
    topic_name: str | None = None,
) -> str:
    """
    To help email clients thread messages from the same conversation together,
    we treat all messages as replies to a synthetic root message. This root
    message's `Message-ID` header is derived from the recipient_id (and topic
    for channel messages), ensuring consistency across all emails in the thread.
    """
    is_dm = recipient_type == Recipient.DIRECT_MESSAGE_GROUP
    native = _format_prepared_email_thread_id
    if callable(native) and (is_dm or topic_name is not None):
        result = cast(
            "str | None",
            native(
                recipient_id, None if is_dm else topic_name, settings.EXTERNAL_HOST_WITHOUT_PORT
            ),
        )
        if result is not None:
            return result

    if is_dm:
        id_left = f"{recipient_id}"
    else:
        assert topic_name is not None
        # Base64-encode the topic name b/c as per RFC 5322, <id_left> needs to be a dot-atom-text.
        # dot-atom-text = 1*atext *("." 1*atext)
        # atext = ALPHA / DIGIT / "!" / "#" / "$" / "%" /  "&" / "'" / "*" / "+" / "-" / "/" /
        #         "=" / "?" / "^" / "_" / "`" / "{" / "|" / "}" / "~"
        # ref:
        # - https://datatracker.ietf.org/doc/html/rfc5322#section-3.6.4
        # - https://datatracker.ietf.org/doc/html/rfc5322#section-3.2.3
        topic_name_base64 = base64.b64encode(topic_name.lower().encode("utf-8")).decode("utf-8")
        id_left = f"{recipient_id}.{topic_name_base64}"

    return f"<{id_left}@{settings.EXTERNAL_HOST_WITHOUT_PORT}>"


def _notification_sender_text(service_name: str) -> str:
    template = _("{service_name} notifications")
    native = _format_prepared_notification_sender
    if callable(native):
        result = cast("str | None", native(template, {"service_name": service_name}))
        if result is not None:
            return result
    return template.format(service_name=service_name)


def _missed_group_email_title(names: list[str]) -> str:
    native = _format_missed_group_email_title
    if callable(native):
        result = cast("str | None", native(names))
        if result is not None:
            return result
    if len(names) == 2:
        return " and ".join(names)
    if len(names) == 3:
        return f"{names[0]}, {names[1]}, and {names[2]}"
    return "{}, and {} others".format(", ".join(names[:2]), len(names) - 2)


_MISSED_EMAIL_FLAG_TRIGGERS = (
    ("topic_wildcard_mentioned", NotificationTriggers.TOPIC_WILDCARD_MENTION, True),
    ("stream_wildcard_mentioned", NotificationTriggers.STREAM_WILDCARD_MENTION, True),
    ("stream_email_notify", NotificationTriggers.STREAM_EMAIL, False),
    ("followed_topic_email_notify", NotificationTriggers.FOLLOWED_TOPIC_EMAIL, False),
    (
        "topic_wildcard_mentioned_in_followed_topic",
        NotificationTriggers.TOPIC_WILDCARD_MENTION_IN_FOLLOWED_TOPIC,
        True,
    ),
    (
        "stream_wildcard_mentioned_in_followed_topic",
        NotificationTriggers.STREAM_WILDCARD_MENTION_IN_FOLLOWED_TOPIC,
        True,
    ),
)


_MISSED_EMAIL_MENTION_TRIGGERS = (
    NotificationTriggers.MENTION,
    *(
        trigger
        for _, trigger, counts_as_mention in _MISSED_EMAIL_FLAG_TRIGGERS
        if counts_as_mention
    ),
)


def _missed_email_senders(
    rows: list[dict[str, Any]], mention_only: bool = False
) -> list[UserProfile]:
    # Rows are the renderer's existing mixed message object and metadata contract.
    mention_triggers = _MISSED_EMAIL_MENTION_TRIGGERS if mention_only else None
    native = _collect_prepared_missed_email_senders
    if callable(native):
        return cast("list[UserProfile]", native(rows, mention_triggers))
    senders: set[UserProfile] = {
        row["message"].sender
        for row in rows
        if mention_triggers is None or row["trigger"] in mention_triggers
    }
    return list(senders)


def _missed_email_flags(
    rows: list[dict[str, Any]], unique_triggers: set[str | None]
) -> dict[str, bool]:
    # Rows are the renderer's existing mixed message object and metadata contract.
    native = _summarize_prepared_missed_email_flags
    if callable(native):
        return cast(
            "dict[str, bool]",
            native(
                rows, unique_triggers, NotificationTriggers.MENTION, _MISSED_EMAIL_FLAG_TRIGGERS
            ),
        )

    flags = {key: trigger in unique_triggers for key, trigger, _ in _MISSED_EMAIL_FLAG_TRIGGERS}
    flags["mention"] = NotificationTriggers.MENTION in unique_triggers or any(
        flags[key] for key, _, counts_as_mention in _MISSED_EMAIL_FLAG_TRIGGERS if counts_as_mention
    )
    flags["personal_mentioned"] = any(
        row["trigger"] == NotificationTriggers.MENTION and row["mentioned_user_group_id"] is None
        for row in rows
    )
    return flags


def do_send_missedmessage_events_reply_in_zulip(
    user_profile: UserProfile, missed_messages: list[dict[str, Any]], message_count: int
) -> None:
    """
    Send a reminder email to a user if she's missed some messages
    by being offline.

    The email will have its reply to address set to a limited used email
    address that will send a Zulip message to the correct recipient. This
    allows the user to respond to missed direct messages, direct message
    groups, and @-mentions directly from the email.

    `user_profile` is the user to send the reminder to
    `missed_messages` is a list of dictionaries to Message objects and other data
                      for a group of messages that share a recipient (and topic)
    """
    from zerver.context_processors import common_context

    recipients = set()
    for missed_message in missed_messages:
        message = missed_message["message"]
        if message.recipient.type == Recipient.DIRECT_MESSAGE_GROUP:
            recipients.add((message.recipient_id, ""))
        else:
            recipients.add((message.recipient_id, message.topic_name().lower()))
    assert len(recipients) == 1, f"Unexpectedly multiple recipients: {recipients!r}"

    # This link is no longer a part of the email, but keeping the code in case
    # we find a clean way to add it back in the future
    unsubscribe_link = one_click_unsubscribe_link(user_profile, "missed_messages")
    context = common_context(user_profile)
    context.update(
        name=user_profile.full_name,
        message_count=message_count,
        unsubscribe_link=unsubscribe_link,
        include_realm_name_in_missedmessage_emails_subject=include_realm_name_in_missedmessage_emails_subject(
            user_profile
        ),
    )

    mentioned_user_group_name = None
    mentioned_user_group_members_count = None
    mentioned_user_group = get_mentioned_user_group(missed_messages, user_profile)
    if mentioned_user_group is not None:
        mentioned_user_group_name = mentioned_user_group.name
        mentioned_user_group_members_count = mentioned_user_group.members_count

    triggers = [message["trigger"] for message in missed_messages]
    unique_triggers = set(triggers)

    flags = _missed_email_flags(missed_messages, unique_triggers)
    mention = flags["mention"]
    context.update(flags, mentioned_user_group_name=mentioned_user_group_name)

    # If this setting (email mirroring integration) is enabled, only then
    # can users reply to email to send message to Zulip. Thus, one must
    # ensure to display warning in the template.
    if settings.EMAIL_GATEWAY_PATTERN:
        context.update(
            reply_to_zulip=True,
        )
    else:
        context.update(
            reply_to_zulip=False,
        )

    from zerver.lib.email_mirror import create_missed_message_address

    reply_to_address = create_missed_message_address(user_profile, missed_messages[0]["message"])
    if reply_to_address == FromAddress.NOREPLY:
        reply_to_name = ""
    else:
        reply_to_name = "Zulip"

    senders = _missed_email_senders(missed_messages)
    message = missed_messages[0]["message"]
    if message.recipient.type == Recipient.DIRECT_MESSAGE_GROUP:
        display_recipient = get_display_recipient(message.recipient)
        narrow_url = direct_message_group_narrow_url(
            user=user_profile,
            display_recipient=display_recipient,
        )
        context.update(narrow_url=narrow_url)
        other_recipients = [r["full_name"] for r in display_recipient if r["id"] != user_profile.id]
        if len(other_recipients) <= 1:
            context.update(group_pm=False, private_message=True)
        else:
            context.update(
                group_pm=True,
                direct_message_group_display_name=_missed_group_email_title(other_recipients),
            )
        synthetic_root_message_id = prepare_synthetic_root_message_id(
            Recipient.DIRECT_MESSAGE_GROUP, message.recipient_id
        )
    elif (
        context["mention"]
        or context["stream_email_notify"]
        or context["followed_topic_email_notify"]
    ):
        # Keep only the senders who actually mentioned the user.
        if context["mention"]:
            senders = _missed_email_senders(missed_messages, mention_only=True)
        assert message.recipient.type == Recipient.STREAM
        stream = Stream.objects.only("id", "name").get(id=message.recipient.type_id)
        narrow_url = message_link_url(
            user_profile.realm, MessageDict.wide_dict(message), conversation_link=not mention
        )
        context.update(narrow_url=narrow_url)
        topic_resolved, bare_topic_name = get_topic_resolution_and_bare_name(message.topic_name())
        display_topic_name = get_topic_display_name(bare_topic_name, user_profile.default_language)
        context.update(
            channel_name=stream.name,
            topic_name=display_topic_name,
            topic_resolved=topic_resolved,
        )
        synthetic_root_message_id = prepare_synthetic_root_message_id(
            Recipient.STREAM, message.recipient_id, topic_name=display_topic_name
        )
    else:
        raise AssertionError("Invalid messages!")

    # If message content is disabled, then flush all information we pass to email.
    if not message_content_allowed_in_missedmessage_emails(user_profile):
        realm = user_profile.realm
        context.update(
            reply_to_zulip=False,
            messages=[],
            sender_str="",
            realm_str=realm.name,
            direct_message_group_display_name="",
            show_message_content=False,
            message_content_disabled_by_user=not user_profile.message_content_in_email_notifications,
            message_content_disabled_by_realm=not realm.message_content_allowed_in_email_notifications,
        )
    else:
        context.update(
            messages=build_message_list(
                user=user_profile,
                messages=[m["message"] for m in missed_messages],
            ),
            sender_str=", ".join(sender.full_name for sender in senders),
            realm_str=user_profile.realm.name,
            show_message_content=True,
        )

    # Soft reactivate the long_term_idle user personally mentioned
    soft_reactivate_if_personal_notification(
        user_profile, unique_triggers, mentioned_user_group_members_count
    )

    with override_language(user_profile.default_language):
        from_name = _notification_sender_text(settings.INSTALLATION_NAME)
    from_address = FromAddress.NOREPLY

    user_tz = user_profile.timezone or settings.TIME_ZONE
    local_time = timezone_now().astimezone(zoneinfo.ZoneInfo(canonicalize_timezone(user_tz)))
    email_dict = {
        "template_prefix": "zerver/emails/missed_message",
        "to_user_ids": [user_profile.id],
        "from_name": from_name,
        "from_address": from_address,
        "reply_to_email": str(Address(display_name=reply_to_name, addr_spec=reply_to_address)),
        "context": context,
        "date": email_format_datetime(local_time),
        "in_reply_to": synthetic_root_message_id,
        "references": synthetic_root_message_id,
    }
    queue_event_on_commit("email_senders", email_dict)

    user_profile.last_reminder = timezone_now()
    user_profile.save(update_fields=["last_reminder"])


@dataclass
class MissedMessageData:
    trigger: str
    mentioned_user_group_id: int | None = None


def _bucket_missed_email_messages(
    messages: Iterable[Message],
) -> dict[tuple[int, str], list[Message]]:
    native = _bucket_prepared_missed_email_messages
    if callable(native):
        return cast("dict[tuple[int, str], list[Message]]", native(messages))

    buckets: dict[tuple[int, str], list[Message]] = defaultdict(list)
    for message in messages:
        buckets[(message.recipient_id, message.topic_name().lower())].append(message)
    return buckets


def _order_missed_email_buckets(
    buckets: dict[tuple[int, str], list[Message]],
) -> list[tuple[int, str]]:
    native = _order_prepared_missed_email_buckets
    if callable(native):
        ordered = cast("list[tuple[int, str]] | None", native(buckets))
        if ordered is not None:
            return ordered
    return sorted(buckets, key=lambda bucket: max(buckets[bucket], key=lambda msg: msg.id).id)


def _prepare_missed_email_bucket(
    messages: Iterable[Message], message_ids: dict[int, MissedMessageData]
) -> list[dict[str, Any]]:
    # This is the existing heterogeneous row contract of the email renderer.
    native = _deduplicate_prepared_missed_email_bucket
    if callable(native):
        return cast("list[dict[str, Any]]", native(messages, message_ids))

    unique_messages = {}
    for m in messages:
        message_info = message_ids.get(m.id)
        unique_messages[m.id] = dict(
            message=m,
            trigger=message_info.trigger if message_info else None,
            mentioned_user_group_id=(
                message_info.mentioned_user_group_id if message_info is not None else None
            ),
        )
    return list(unique_messages.values())


def handle_missedmessage_emails(
    user_profile_id: int, message_ids: dict[int, MissedMessageData]
) -> None:
    user_profile = get_user_profile_by_id(user_profile_id)
    # Bots don't have real email addresses, and should have been
    # filtered previously.
    assert not user_profile.is_bot

    if not user_profile.enable_offline_email_notifications:
        # BUG: Investigate why it's possible to get here.
        return  # nocoverage

    if user_profile.delivery_email == "":
        # The assertions here are to help document the only circumstance under which
        # this condition should be possible.
        assert (
            user_profile.realm.demo_organization_scheduled_deletion_date is not None
            and user_profile.is_realm_owner
        )
        # Because demo organizations are created without setting an email, we can't
        # send any missed message emails until they add an email to their account,
        # e.g., they receive a direct message from the Welcome or Notification bot.
        return

    # Note: This query structure automatically filters out any
    # messages that were permanently deleted, since those would now be
    # in the ArchivedMessage table, not the Message table.
    messages = Message.objects.filter(
        # Uses index: zerver_message_pkey
        usermessage__user_profile_id=user_profile,
        id__in=message_ids,
        usermessage__flags=~UserMessage.flags.read,
        # Cancel missed-message emails for deleted messages
    ).exclude(content="(deleted)")

    if not messages:
        return

    # Group only the currently selected messages; context is added separately.
    messages_by_bucket = _bucket_missed_email_messages(messages)

    message_count_by_bucket = {
        bucket_tup: len(msgs) for bucket_tup, msgs in messages_by_bucket.items()
    }

    for msg_list in messages_by_bucket.values():
        msg = min(msg_list, key=lambda msg: msg.date_sent)
        if msg.is_channel_message and UserMessage.has_any_mentions(user_profile_id, msg.id):
            context_messages = get_context_for_message(msg)
            filtered_context_messages = bulk_access_messages(
                user_profile, context_messages, is_modifying_message=False
            )
            msg_list.extend(filtered_context_messages)

    # Send an email per bucket, starting with the least recently-active discussion.
    for bucket_tup in _order_missed_email_buckets(messages_by_bucket):
        do_send_missedmessage_events_reply_in_zulip(
            user_profile,
            _prepare_missed_email_bucket(messages_by_bucket[bucket_tup], message_ids),
            message_count_by_bucket[bucket_tup],
        )


def get_onboarding_email_schedule(
    user: UserProfile, demo_organization_creator: bool = False
) -> dict[str, timedelta]:
    user_tz = user.timezone
    if user_tz == "":
        user_tz = "UTC"

    # Because demo organizations are created without setting an email for the
    # owner's account, we schedule these emails when/if they add an email to
    # their account.
    if demo_organization_creator:
        start_date = timezone_now()
    else:
        start_date = user.date_joined

    day_of_week_user_registered = start_date.astimezone(
        zoneinfo.ZoneInfo(canonicalize_timezone(user_tz))
    ).isoweekday()

    delay = getattr(_rust_onboarding_email_delay, "prepared_onboarding_email_delay_days", None)
    if callable(delay):
        offsets = cast("tuple[int, int, int] | None", delay(day_of_week_user_registered))
        if offsets is not None:
            topics, guide, team = offsets
            return {
                "onboarding_zulip_topics": timedelta(days=topics, hours=-1),
                "onboarding_zulip_guide": timedelta(days=guide, hours=-1),
                "onboarding_team_to_zulip": timedelta(days=team, hours=-1),
            }

    onboarding_emails = {
        # The delay should be 1 hour before the below specified number of days
        # as our goal is to maximize the chance that this email is near the top
        # of the user's inbox when the user sits down to deal with their inbox,
        # or comes in while they are dealing with their inbox.
        "onboarding_zulip_topics": timedelta(days=2, hours=-1),
        "onboarding_zulip_guide": timedelta(days=4, hours=-1),
        "onboarding_team_to_zulip": timedelta(days=6, hours=-1),
    }

    # General rules for scheduling welcome emails flow:
    # -Do not send emails on Saturday or Sunday
    # -Have at least one weekday between each (potential) email

    # User registered on Monday
    if day_of_week_user_registered == 1:
        # Send onboarding_team_to_zulip on Tuesday
        onboarding_emails["onboarding_team_to_zulip"] = timedelta(days=8, hours=-1)

    # User registered on Tuesday
    if day_of_week_user_registered == 2:
        # Send onboarding_zulip_guide on Monday
        onboarding_emails["onboarding_zulip_guide"] = timedelta(days=6, hours=-1)
        # Send onboarding_team_to_zulip on Wednesday
        onboarding_emails["onboarding_team_to_zulip"] = timedelta(days=8, hours=-1)

    # User registered on Wednesday
    if day_of_week_user_registered == 3:
        # Send onboarding_zulip_guide on Tuesday
        onboarding_emails["onboarding_zulip_guide"] = timedelta(days=6, hours=-1)
        # Send onboarding_team_to_zulip on Thursday
        onboarding_emails["onboarding_team_to_zulip"] = timedelta(days=8, hours=-1)

    # User registered on Thursday
    if day_of_week_user_registered == 4:
        # Send onboarding_zulip_topics on Monday
        onboarding_emails["onboarding_zulip_topics"] = timedelta(days=4, hours=-1)
        # Send onboarding_zulip_guide on Wednesday
        onboarding_emails["onboarding_zulip_guide"] = timedelta(days=6, hours=-1)
        # Send onboarding_team_to_zulip on Friday
        onboarding_emails["onboarding_team_to_zulip"] = timedelta(days=8, hours=-1)

    # User registered on Friday
    if day_of_week_user_registered == 5:
        # Send onboarding_zulip_topics on Tuesday
        onboarding_emails["onboarding_zulip_topics"] = timedelta(days=4, hours=-1)
        # Send onboarding_zulip_guide on Thursday
        onboarding_emails["onboarding_zulip_guide"] = timedelta(days=6, hours=-1)
        # Send onboarding_team_to_zulip on Monday
        onboarding_emails["onboarding_team_to_zulip"] = timedelta(days=10, hours=-1)

    # User registered on Saturday; no adjustments needed

    # User registered on Sunday
    if day_of_week_user_registered == 7:
        # Send onboarding_team_to_zulip on Monday
        onboarding_emails["onboarding_team_to_zulip"] = timedelta(days=8, hours=-1)

    return onboarding_emails


_rust_org_guide = load_native_contract("ZULIP_RUST_ORG_GUIDE", "ORG_GUIDE_API")


def get_org_type_zulip_guide(realm: Realm) -> tuple[Any, str]:
    native = getattr(_rust_org_guide, "select_prepared_organization_guide", None)
    if callable(native):
        result = native(realm, Realm.ORG_TYPES)
        if result is not None:
            return result
    else:
        for realm_type, realm_type_details in Realm.ORG_TYPES.items():
            if realm_type_details["id"] == realm.org_type:
                organization_type_in_template = realm_type

                # There are two education organization types that receive the same email
                # content, so we simplify to one shared template context value here.
                if organization_type_in_template == "education_nonprofit":
                    organization_type_in_template = "education"

                return (
                    realm_type_details["onboarding_zulip_guide_url"],
                    organization_type_in_template,
                )

    # Log problem, and return values that will not send onboarding_zulip_guide email.
    logging.error("Unknown organization type '%s'", realm.org_type)
    return (None, "")


_rust_welcome_sender = load_native_contract("ZULIP_RUST_WELCOME_SENDER", "WELCOME_SENDER_API")


def welcome_sender_information() -> tuple[str | None, str]:
    native = getattr(_rust_welcome_sender, "select_prepared_welcome_sender", None)
    if callable(native):
        return native(settings, FromAddress)
    if settings.WELCOME_EMAIL_SENDER is not None:
        from_name = settings.WELCOME_EMAIL_SENDER["name"]
        from_address = settings.WELCOME_EMAIL_SENDER["email"]
    else:
        from_name = None
        from_address = FromAddress.support_placeholder

    return (from_name, from_address)


_build_prepared_welcome_email_links = getattr(
    _rust_welcome_sender, "build_prepared_welcome_email_links", None
)

_REGISTERED_EMAIL_LINKS = (
    ("getting_organization_started_link", "/help/moving-to-zulip"),
    ("getting_user_started_link", "/help/getting-started-with-zulip"),
)
_TOPICS_EMAIL_LINKS = (
    ("move_messages_link", "/help/move-content-to-another-topic"),
    ("rename_topics_link", "/help/rename-a-topic"),
    ("move_channels_link", "/help/move-content-to-another-channel"),
)
_TEAM_EMAIL_LINKS = (
    ("get_organization_started", "/help/moving-to-zulip"),
    ("invite_users", "/help/invite-users-to-join"),
    ("trying_out_zulip", "/help/trying-out-zulip"),
)


def _welcome_email_links(realm_url: str, links: tuple[tuple[str, str], ...]) -> dict[str, str]:
    native = _build_prepared_welcome_email_links
    if callable(native):
        context = cast("dict[str, str] | None", native(realm_url, links))
        if context is not None:
            return context
    return {field: realm_url + path for field, path in links}


def send_account_registered_email(user: UserProfile, realm_creation: bool = False) -> None:
    # Imported here to avoid import cycles.
    from zerver.context_processors import common_context

    if user.delivery_email == "":
        # Do not attempt to enqueue welcome emails for users without an email address.
        # The assertions here are to help document the only circumstance under which
        # this condition should be possible.
        assert user.realm.demo_organization_scheduled_deletion_date is not None and realm_creation
        return

    from_name, from_address = welcome_sender_information()
    realm_url = user.realm.url

    account_registered_context = common_context(user)
    account_registered_context.update(
        realm_creation=realm_creation,
        email=user.delivery_email,
        is_realm_admin=user.is_realm_admin,
    )

    account_registered_context.update(_welcome_email_links(realm_url, _REGISTERED_EMAIL_LINKS))

    # Imported here to avoid import cycles.
    from zproject.backends import ZulipLDAPAuthBackend, email_belongs_to_ldap

    if email_belongs_to_ldap(user.realm, user.delivery_email):
        account_registered_context["ldap"] = True
        for backend in get_backends():
            # If the user is doing authentication via LDAP, Note that
            # we exclude ZulipLDAPUserPopulator here, since that
            # isn't used for authentication.
            if isinstance(backend, ZulipLDAPAuthBackend):
                account_registered_context["ldap_username"] = backend.django_to_ldap_username(
                    user.delivery_email
                )
                break

    send_future_email(
        "zerver/emails/account_registered",
        user.realm,
        to_user_ids=[user.id],
        from_name=from_name,
        from_address=from_address,
        context=account_registered_context,
    )


def enqueue_welcome_emails(
    user: UserProfile, realm_creation: bool = False, demo_organization_creator: bool = False
) -> None:
    # Imported here to avoid import cycles.
    from zerver.context_processors import common_context

    if user.delivery_email == "":
        # Do not attempt to enqueue welcome emails for users without an email address.
        # The assertions here are to help document the only circumstance under which
        # this condition should be possible.
        assert user.realm.demo_organization_scheduled_deletion_date is not None and realm_creation
        return

    from_name, from_address = welcome_sender_information()
    other_account_count = (
        UserProfile.objects.filter(delivery_email__iexact=user.delivery_email)
        .exclude(id=user.id)
        .count()
    )
    unsubscribe_link = one_click_unsubscribe_link(user, "welcome")
    realm_url = user.realm.url

    # Any emails scheduled below should be added to the logic in get_onboarding_email_schedule
    # to determine how long to delay sending the email based on when the user signed up.
    onboarding_email_schedule = get_onboarding_email_schedule(user, demo_organization_creator)

    if other_account_count == 0:
        onboarding_zulip_topics_context = common_context(user)

        onboarding_zulip_topics_context.update(
            unsubscribe_link=unsubscribe_link,
            **_welcome_email_links(realm_url, _TOPICS_EMAIL_LINKS),
        )

        send_future_email(
            "zerver/emails/onboarding_zulip_topics",
            user.realm,
            to_user_ids=[user.id],
            from_name=from_name,
            from_address=from_address,
            context=onboarding_zulip_topics_context,
            delay=onboarding_email_schedule["onboarding_zulip_topics"],
        )

    # We only send the onboarding_zulip_guide email for a subset of Realm.ORG_TYPES
    onboarding_zulip_guide_url, organization_type_reference = get_org_type_zulip_guide(user.realm)

    # Only send follow_zulip_guide to "/for/communities/" guide if user is realm admin.
    # TODO: Remove this condition and related tests when guide is updated;
    # see https://github.com/zulip/zulip/issues/24822.
    if (
        onboarding_zulip_guide_url == Realm.ORG_TYPES["community"]["onboarding_zulip_guide_url"]
        and not user.is_realm_admin
    ):
        onboarding_zulip_guide_url = None

    if onboarding_zulip_guide_url is not None:
        onboarding_zulip_guide_context = common_context(user)
        onboarding_zulip_guide_context.update(
            # We use the same unsubscribe link in both onboarding_zulip_topics
            # and onboarding_zulip_guide as these links do not expire.
            unsubscribe_link=unsubscribe_link,
            organization_type=organization_type_reference,
            zulip_guide_link=onboarding_zulip_guide_url,
        )

        send_future_email(
            "zerver/emails/onboarding_zulip_guide",
            user.realm,
            to_user_ids=[user.id],
            from_name=from_name,
            from_address=from_address,
            context=onboarding_zulip_guide_context,
            delay=onboarding_email_schedule["onboarding_zulip_guide"],
        )

    # We only send the onboarding_team_to_zulip email to user who created the organization.
    if realm_creation or demo_organization_creator:
        onboarding_team_to_zulip_context = common_context(user)
        onboarding_team_to_zulip_context.update(
            unsubscribe_link=unsubscribe_link,
            **_welcome_email_links(realm_url, _TEAM_EMAIL_LINKS),
            why_zulip="https://zulip.com/why-zulip/",
        )

        send_future_email(
            "zerver/emails/onboarding_team_to_zulip",
            user.realm,
            to_user_ids=[user.id],
            from_name=from_name,
            from_address=from_address,
            context=onboarding_team_to_zulip_context,
            delay=onboarding_email_schedule["onboarding_team_to_zulip"],
        )

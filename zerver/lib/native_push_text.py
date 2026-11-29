"""Formatting of plaintext already prepared by Django for mobile push."""

from collections.abc import Callable
from typing import Literal, cast

import lxml.html

from zerver.lib.native_backend import load_native_contract
from zerver.lib.types import UserDisplayRecipient

_backend = load_native_contract("ZULIP_RUST_PUSH_TEXT", "MOBILE_PUSH_TEXT_API")
_element_backend = load_native_contract(
    "ZULIP_RUST_MOBILE_PUSH_ELEMENT_TEXT", "MOBILE_PUSH_ELEMENT_TEXT_API"
)

MobileElementText = Callable[[lxml.html.HtmlElement, Callable[[str], str]], str | None]


def get_element_text_renderer() -> MobileElementText | None:
    native = getattr(_element_backend, "render_mobile_push_element_text", None)
    return cast("MobileElementText", native) if callable(native) else None


_ordered_list_backend = load_native_contract(
    "ZULIP_RUST_MOBILE_ORDERED_LIST", "MOBILE_ORDERED_LIST_API"
)


_plain_preview_tree_backend = load_native_contract(
    "ZULIP_RUST_MOBILE_PLAIN_PREVIEW_TREE", "MOBILE_PLAIN_PREVIEW_TREE_API"
)
_PLAIN_PREVIEW_TAGS = frozenset(
    {
        "div",
        "p",
        "br",
        "hr",
        "span",
        "a",
        "b",
        "strong",
        "em",
        "i",
        "u",
        "s",
        "del",
        "code",
        "pre",
        "li",
        "ul",
        "img",
        "table",
        "caption",
        "thead",
        "tbody",
        "tfoot",
        "tr",
        "th",
        "td",
        "colgroup",
        "col",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
    }
)
_MAX_PREVIEW_NODES = 512
_base_payload_backend = load_native_contract(
    "ZULIP_RUST_MOBILE_BASE_PAYLOAD", "MOBILE_BASE_PAYLOAD_API"
)


_message_identity_backend = load_native_contract(
    "ZULIP_RUST_MOBILE_MESSAGE_IDENTITY", "MOBILE_MESSAGE_IDENTITY_API"
)


def format_message_identity(
    payload: dict[str, object], message_id: int, mode: Literal["apns", "legacy", "modern"]
) -> bool:
    native = getattr(_message_identity_backend, "format_mobile_message_identity", None)
    return cast(bool, native(payload, message_id, mode)) if callable(native) else False


_android_message_envelope_backend = load_native_contract(
    "ZULIP_RUST_ANDROID_MESSAGE_ENVELOPE", "ANDROID_MESSAGE_ENVELOPE_API"
)


def format_android_message(
    payload: dict[str, object],
    timestamp: int,
    content: str,
    sender_name: str,
    sender_avatar_url: str,
) -> dict[str, str] | None:
    native = getattr(_android_message_envelope_backend, "format_prepared_android_message", None)
    if not callable(native):
        return None
    return cast(
        "dict[str, str]", native(payload, timestamp, content, sender_name, sender_avatar_url)
    )


_direct_recipients_backend = load_native_contract(
    "ZULIP_RUST_MOBILE_DIRECT_RECIPIENTS", "MOBILE_DIRECT_RECIPIENTS_API"
)


def format_direct_recipient_ids(
    recipients: list[UserDisplayRecipient], get_sender_id: Callable[[], int]
) -> list[int] | None:
    native = getattr(_direct_recipients_backend, "format_mobile_direct_recipient_ids", None)
    return cast("list[int] | None", native(recipients, get_sender_id)) if callable(native) else None


_channel_recipient_backend = load_native_contract(
    "ZULIP_RUST_MOBILE_CHANNEL_RECIPIENT", "MOBILE_CHANNEL_RECIPIENT_API"
)


def format_channel_recipient(
    payload: dict[str, object], channel_id: int, channel_name: str, legacy: bool
) -> bool:
    native = getattr(_channel_recipient_backend, "format_mobile_channel_recipient", None)
    if not callable(native) or type(legacy) is not bool:
        return False
    return cast(bool, native(payload, channel_id, channel_name, legacy))


_apns_alert_title_backend = load_native_contract(
    "ZULIP_RUST_APNS_ALERT_TITLE", "APNS_ALERT_TITLE_API"
)


def get_apns_title_renderer() -> Callable[..., str] | None:
    native = getattr(_apns_alert_title_backend, "render_prepared_apns_title", None)
    return cast("Callable[..., str]", native) if callable(native) else None


def format_apns_group_title(names: list[str]) -> str | None:
    native = getattr(_apns_alert_title_backend, "format_apns_group_title", None)
    return cast("str | None", native(names)) if callable(native) else None


def format_apns_channel_title(channel: str, topic: str) -> str | None:
    native = getattr(_apns_alert_title_backend, "format_apns_channel_title", None)
    return cast("str | None", native(channel, topic)) if callable(native) else None


_apns_alert_subtitle_backend = load_native_contract(
    "ZULIP_RUST_APNS_ALERT_SUBTITLE", "APNS_ALERT_SUBTITLE_API"
)


def render_apns_subtitle(
    sender_name: str,
    trigger: str,
    group_name: str | None,
    trigger_names: tuple[str, tuple[str, ...]],
    is_small_group: Callable[[], bool],
    render_mention: Callable[[str], str],
) -> str | None:
    native = getattr(_apns_alert_subtitle_backend, "render_prepared_apns_subtitle", None)
    if not callable(native):
        return None
    return cast(
        "str | None",
        native(sender_name, trigger, group_name, trigger_names, is_small_group, render_mention),
    )


_apns_message_envelope_backend = load_native_contract(
    "ZULIP_RUST_APNS_MESSAGE_ENVELOPE", "APNS_MESSAGE_ENVELOPE_API"
)


def remove_legacy_apns_fields(payload: dict[str, object]) -> bool:
    native = getattr(_apns_message_envelope_backend, "remove_legacy_apns_fields", None)
    if not callable(native) or type(payload) is not dict:
        return False
    native(payload)
    return True


def assemble_apns_remove(badge: int, payload: dict[str, object]) -> dict[str, object] | None:
    native = getattr(_apns_message_envelope_backend, "assemble_prepared_apns_remove", None)
    return cast("dict[str, object]", native(badge, payload)) if callable(native) else None


def assemble_apns_message(
    title: str,
    subtitle: str,
    body: str,
    badge: int,
    payload: dict[str, object],
) -> dict[str, object] | None:
    native = getattr(_apns_message_envelope_backend, "assemble_prepared_apns_message", None)
    return (
        cast("dict[str, object]", native(title, subtitle, body, badge, payload))
        if callable(native)
        else None
    )


def assemble_apns_reaction(
    title: str, body: str, payload: dict[str, object]
) -> dict[str, object] | None:
    native = getattr(_apns_message_envelope_backend, "assemble_prepared_apns_reaction", None)
    return cast("dict[str, object]", native(title, body, payload)) if callable(native) else None


MobileBaseFormatter = Callable[[tuple[str, int, str] | None, str, str, int], dict[str, object]]


def get_base_payload_formatter() -> MobileBaseFormatter | None:
    native = getattr(_base_payload_backend, "format_mobile_base_payload", None)
    return cast("MobileBaseFormatter", native) if callable(native) else None


_remove_payload_backend = load_native_contract(
    "ZULIP_RUST_MOBILE_REMOVE_PAYLOAD", "MOBILE_REMOVE_PAYLOAD_API"
)


def format_remove_fields(
    payload: dict[str, object], message_ids: list[int], for_legacy_clients: bool
) -> bool:
    native = getattr(_remove_payload_backend, "format_mobile_remove_fields", None)
    if not callable(native) or type(for_legacy_clients) is not bool:
        return False
    return cast(bool, native(payload, message_ids, for_legacy_clients))


def render_plain_preview_tree(
    element: lxml.html.HtmlElement, *, use_stock_emoji: bool = True
) -> str | None:
    native = getattr(_plain_preview_tree_backend, "render_plain_mobile_preview_tree", None)
    if not callable(native):
        return None
    quote_native = getattr(_plain_preview_tree_backend, "render_mobile_preview_quote_tree", None)
    ordered_native = getattr(
        _plain_preview_tree_backend, "render_mobile_preview_ordered_tree", None
    )
    spoiler_native = getattr(
        _plain_preview_tree_backend, "render_mobile_preview_spoiler_tree", None
    )
    emoji_native = getattr(_plain_preview_tree_backend, "render_mobile_preview_emoji_tree", None)
    rows: list[tuple[int, str, str]] = []
    emoji_rows: set[int] = set()
    spoiler_rows: set[int] = set()
    quote_flags: list[bool] = []
    list_starts: dict[int, int] = {}
    pending = [(0, element)]
    while pending:
        depth, node = pending.pop()
        if type(node) is not lxml.html.HtmlElement:
            return None
        quote = node.tag == "blockquote"
        ordered = node.tag == "ol"
        if (
            (quote and not callable(quote_native))
            or (ordered and not callable(ordered_native))
            or (not quote and not ordered and node.tag not in _PLAIN_PREVIEW_TAGS)
        ):
            return None
        classes = node.get("class", "")
        if "spoiler-block" in classes:
            if (
                not callable(spoiler_native)
                or node.tag != "div"
                or classes != "spoiler-block"
                or len(node) != 2
                or node[0].tag != "div"
                or node[0].get("class") != "spoiler-header"
                or node[1].tag != "div"
                or node[1].get("class") != "spoiler-content"
                or node[1].get("aria-hidden") != "true"
                or depth >= 128
                or len(rows) + len(pending) + 1 >= _MAX_PREVIEW_NODES
            ):
                return None
            spoiler_rows.add(len(rows))
            rows.append((depth, "", ""))
            quote_flags.append(False)
            # The hidden subtree is not traversed or passed to the renderer.
            pending.append((depth + 1, node[0]))
            continue
        emoji_code: str | None = None
        if "emoji" in classes and not (node.tag == "img" and classes == "emoji"):
            prefix = "emoji emoji-"
            if (
                not use_stock_emoji
                or not callable(emoji_native)
                or node.tag != "span"
                or node.get("role") != "img"
                or not classes.startswith(prefix)
            ):
                return None
            emoji_code = classes[len(prefix) :]
            if not emoji_code or not all(char in "0123456789abcdefABCDEF-" for char in emoji_code):
                return None
        if depth > 128 or len(rows) + len(pending) + len(node) >= _MAX_PREVIEW_NODES:
            return None
        # A preview includes only the image's alternate text, never its URL.
        text = node.get("alt", "") if node.tag == "img" else node.text or ""
        if ordered:
            # Retain Python's int parsing (Unicode digits, signs and underscores).
            # An invalid or very large start is handled by the existing renderer.
            try:
                start = int(node.get("start", "1"))
            except ValueError:
                return None
            if start < -(1 << 63) or start + max(0, len(node) - 1) >= 1 << 63:
                return None
            list_starts[len(rows)] = start
        if emoji_code is not None:
            emoji_rows.add(len(rows))
            text = emoji_code
        rows.append((depth, text, node.tail or ""))
        quote_flags.append(quote)
        pending.extend((depth + 1, child) for child in reversed(node))
    if emoji_rows:
        assert callable(emoji_native)
        return cast(
            "str | None",
            emoji_native(
                [
                    (
                        *row,
                        quote,
                        list_starts.get(index),
                        index in spoiler_rows,
                        index in emoji_rows,
                    )
                    for index, (row, quote) in enumerate(zip(rows, quote_flags, strict=True))
                ],
            ),
        )
    if spoiler_rows:
        assert callable(spoiler_native)
        return cast(
            "str | None",
            spoiler_native(
                [
                    (*row, quote, list_starts.get(index), index in spoiler_rows)
                    for index, (row, quote) in enumerate(zip(rows, quote_flags, strict=True))
                ],
            ),
        )
    if list_starts:
        assert callable(ordered_native)
        return cast(
            "str | None",
            ordered_native(
                [
                    (*row, quote, list_starts.get(index))
                    for index, (row, quote) in enumerate(zip(rows, quote_flags, strict=True))
                ],
            ),
        )
    if any(quote_flags):
        assert callable(quote_native)
        return cast(
            "str | None",
            quote_native([(*row, quote) for row, quote in zip(rows, quote_flags, strict=True)]),
        )
    return cast("str | None", native(rows))


_quote_attribution_backend = load_native_contract(
    "ZULIP_RUST_MOBILE_QUOTE_ATTRIBUTION", "MOBILE_QUOTE_ATTRIBUTION_API"
)

MobileQuoteAttribution = Callable[[lxml.html.HtmlElement, Callable[[str], bool]], bool]


def get_quote_attribution_classifier() -> MobileQuoteAttribution | None:
    native = getattr(_quote_attribution_backend, "classify_mobile_quote_attribution", None)
    return cast("MobileQuoteAttribution", native) if callable(native) else None


_quote_collapse_backend = load_native_contract(
    "ZULIP_RUST_MOBILE_QUOTE_COLLAPSE", "MOBILE_QUOTE_COLLAPSE_API"
)


def plan_quote_collapse(statuses: list[bool]) -> list[bool | None] | None:
    native = getattr(_quote_collapse_backend, "plan_mobile_quote_collapse", None)
    return cast("list[bool | None] | None", native(statuses)) if callable(native) else None


_spoiler_header_backend = load_native_contract(
    "ZULIP_RUST_MOBILE_SPOILER_HEADER", "MOBILE_SPOILER_HEADER_API"
)


def format_spoiler_header(text: str) -> str | None:
    native = getattr(_spoiler_header_backend, "format_mobile_spoiler_header", None)
    return cast("str | None", native(text)) if callable(native) else None


OrderedListFormatter = Callable[[list[str], int, int], str | None]


def get_ordered_list_formatter() -> OrderedListFormatter | None:
    native = getattr(_ordered_list_backend, "format_mobile_ordered_list", None)
    return cast("OrderedListFormatter", native) if callable(native) else None


def quote(text: str) -> str | None:
    if _backend is None:
        return None
    native = getattr(_backend, "quote_mobile_push_text", None)
    return cast("str | None", native(text)) if callable(native) else None


def truncate(text: str) -> tuple[str, bool] | None:
    if _backend is None:
        return None
    native = getattr(_backend, "truncate_mobile_push_text", None)
    return cast("tuple[str, bool] | None", native(text)) if callable(native) else None

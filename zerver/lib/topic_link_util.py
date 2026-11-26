# See the Zulip URL spec at https://zulip.com/api/zulip-urls
#
# Keep this synchronized with web/src/topic_link_util.ts

import re as re
from typing import cast

from zerver.lib.native_backend import load_native_contract
from zerver.lib.url_encoding import encode_channel, encode_hash_component
from zerver.models.messages import Message

invalid_stream_topic_regex = re.compile(r"[`>*&\[\]]|(\$\$)")


def will_produce_broken_stream_topic_link(word: str) -> bool:
    if (
        _native_topic_link_has_breaking_syntax is not None
        and invalid_stream_topic_regex is _reference_invalid_stream_topic_regex
    ):
        broken = _native_topic_link_has_breaking_syntax(word)
        if broken is not None:
            return cast(bool, broken)
    return bool(invalid_stream_topic_regex.search(word))


TOPIC_LINK_SYNTAX_FOR_DISPLAY = "#{channel_name} > {topic_name}"

escape_mapping = {
    "`": "&#96;",
    ">": "&gt;",
    "*": "&#42;",
    "&": "&amp;",
    "$$": "&#36;&#36;",
    "[": "&#91;",
    "]": "&#93;",
}


_reference_escape_mapping = escape_mapping.copy()
_reference_invalid_stream_topic_regex = invalid_stream_topic_regex
_reference_re_sub = re.sub
_caption_escape_backend = load_native_contract(
    "ZULIP_RUST_TOPIC_LINK_LABEL_ESCAPE", "TOPIC_LINK_LABEL_ESCAPE_API"
)
_native_topic_link_has_breaking_syntax = getattr(
    _caption_escape_backend, "exact_topic_link_has_breaking_syntax", None
)
_render_prepared_topic_link_label = getattr(
    _caption_escape_backend, "render_prepared_topic_link_label", None
)
_render_prepared_topic_markdown_fallback = getattr(
    _caption_escape_backend, "render_prepared_topic_markdown_fallback", None
)


_syntax_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_TOPIC_LINK_SYNTAX", "PREPARED_TOPIC_LINK_SYNTAX_API"
)
_render_prepared_topic_link_syntax = getattr(
    _syntax_backend, "render_prepared_topic_link_syntax", None
)


def escape_invalid_stream_topic_characters(text: str) -> str:
    native = getattr(_caption_escape_backend, "escape_exact_topic_link_label", None)
    if (
        callable(native)
        and re.sub is _reference_re_sub
        and invalid_stream_topic_regex is _reference_invalid_stream_topic_regex
        and type(escape_mapping) is dict
        and all(type(key) is str and type(value) is str for key, value in escape_mapping.items())
        and escape_mapping == _reference_escape_mapping
    ):
        escaped = cast("str | None", native(text))
        if escaped is not None:
            return escaped
    return re.sub(
        invalid_stream_topic_regex,
        lambda match: escape_mapping.get(match.group(0), match.group(0)),
        text,
    )


def get_message_link_label(
    stream_name: str, topic_name: str | None = None, message_id: int | None = None
) -> str:
    """The text label for a channel/topic/message Markdown link, of the form
    "#channel > topic @ 💬" (matching the web app's "Copy link to message").

    Characters that would break the surrounding Markdown link syntax are
    escaped, and an empty topic is shown using its fallback display name.
    """
    escape = escape_invalid_stream_topic_characters
    if _render_prepared_topic_link_label is not None:
        return _render_prepared_topic_link_label(
            stream_name, topic_name, message_id, escape, lambda: Message.EMPTY_TOPIC_FALLBACK_NAME
        )
    text = f"#{escape(stream_name)}"
    if topic_name is not None:
        if topic_name == "":
            topic_name = Message.EMPTY_TOPIC_FALLBACK_NAME
        text += f" > {escape(topic_name)}"

    if message_id is not None:
        text += " @ 💬"

    return text


def get_fallback_markdown_link(
    stream_id: int,
    stream_name: str,
    topic_name: str | None = None,
    message_id: int | None = None,
    *,
    with_message_id: int | None = None,
) -> str:
    """
    Helper that should only be called by other methods in this file.

    Generates the vanilla markdown link syntax for a stream/topic/message link, as
    a fallback for cases where the nicer Zulip link syntax would not
    render properly due to special characters in the channel or topic name.

    `with_message_id` makes a topic link follow that message if the
    topic is later moved or renamed, as the `#**channel>topic**` syntax
    does when rendered.
    """
    if _render_prepared_topic_markdown_fallback is not None:
        return _render_prepared_topic_markdown_fallback(
            (stream_id, stream_name, topic_name, message_id, with_message_id),
            encode_channel,
            encode_hash_component,
            get_message_link_label,
        )
    link = f"#narrow/channel/{encode_channel(stream_id, stream_name)}"
    if topic_name is not None:
        link += f"/topic/{encode_hash_component(topic_name)}"

    if with_message_id is not None:
        link += f"/with/{with_message_id}"

    if message_id is not None:
        link += f"/near/{message_id}"

    text = get_message_link_label(stream_name, topic_name, message_id)
    return f"[{text}]({link})"


def topic_link_needs_fallback_markdown_link(stream_name: str, topic_name: str) -> bool:
    return will_produce_broken_stream_topic_link(
        stream_name
    ) or will_produce_broken_stream_topic_link(topic_name)


def get_message_link_syntax(
    stream_id: int, stream_name: str, topic_name: str, message_id: int
) -> str:
    if (
        _render_prepared_topic_link_syntax is not None
        and type(topic_name) is str
        and type(message_id) is int
    ):
        result = _render_prepared_topic_link_syntax(
            stream_name,
            topic_name,
            message_id,
            lambda: topic_link_needs_fallback_markdown_link(stream_name, topic_name),
            lambda: get_fallback_markdown_link(stream_id, stream_name, topic_name, message_id),
        )
        if result is not None:
            return result[0]
    # If the stream/topic name is such that it will
    # generate an invalid #**stream>topic@message_id** syntax,
    # we revert to generating the normal markdown syntax for a link.
    if topic_link_needs_fallback_markdown_link(stream_name, topic_name):
        return get_fallback_markdown_link(stream_id, stream_name, topic_name, message_id)
    return f"#**{stream_name}>{topic_name}@{message_id}**"


def get_stream_topic_link_syntax(
    stream_id: int, stream_name: str, topic_name: str, *, with_message_id: int | None = None
) -> str:
    if _render_prepared_topic_link_syntax is not None and type(topic_name) is str:
        result = _render_prepared_topic_link_syntax(
            stream_name,
            topic_name,
            None,
            lambda: topic_link_needs_fallback_markdown_link(stream_name, topic_name),
            lambda: get_fallback_markdown_link(
                stream_id, stream_name, topic_name, with_message_id=with_message_id
            ),
        )
        if result is not None:
            return result[0]
    # If the stream/topic name is such that it will generate an invalid #**stream>topic** syntax,
    # we revert to generating the normal markdown syntax for a link.
    if topic_link_needs_fallback_markdown_link(stream_name, topic_name):
        return get_fallback_markdown_link(
            stream_id, stream_name, topic_name, with_message_id=with_message_id
        )
    return f"#**{stream_name}>{topic_name}**"


def get_stream_link_syntax(stream_id: int, stream_name: str) -> str:
    if _render_prepared_topic_link_syntax is not None:
        result = _render_prepared_topic_link_syntax(
            stream_name,
            None,
            None,
            lambda: will_produce_broken_stream_topic_link(stream_name),
            lambda: get_fallback_markdown_link(stream_id, stream_name),
        )
        if result is not None:
            return result[0]
    # If the stream name is such that it will generate an invalid #**stream** syntax,
    # we revert to generating the normal markdown syntax for a link.
    if will_produce_broken_stream_topic_link(stream_name):
        return get_fallback_markdown_link(stream_id, stream_name)
    return f"#**{stream_name}**"

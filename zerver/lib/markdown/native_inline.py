import re
import sys
from collections.abc import Callable
from typing import TYPE_CHECKING, Protocol, TypeAlias, cast
from urllib import parse as urlparse
from xml.etree.ElementTree import Element

import regex
from markdown import inlinepatterns, util

from zerver.lib.markdown import native_autolinks, native_channels, native_media, native_mentions
from zerver.lib.markdown.emphasis import EmphasisPattern
from zerver.lib.markdown.inline_code import BacktickPattern
from zerver.lib.markdown.native_autolinks import AutolinkSpec
from zerver.lib.markdown.native_channels import ChannelInputs
from zerver.lib.markdown.native_media import MediaInputs
from zerver.lib.markdown.native_mentions import MentionInputs
from zerver.lib.markdown.tex_syntax import TexPattern
from zerver.lib.markdown.unescape import UnescapeTreeprocessor
from zerver.lib.native_backend import is_python_3_12

if TYPE_CHECKING:
    from zerver.lib.markdown.inline_stash import InlineProcessor

Text: TypeAlias = tuple[str, bool]
Node: TypeAlias = tuple[str, str, Text | None, Text | None, list[int]]
PlannedNode: TypeAlias = tuple[str, str, Text | None, Text | None, list[int], list[tuple[str, str]]]
EmojiCatalog: TypeAlias = tuple[dict[str, str], dict[str, str]]
EmoticonCatalog: TypeAlias = tuple[list[tuple[str, str]], dict[str, str]]
UnicodeEmojiCatalog: TypeAlias = tuple[str, dict[str, str]]
LinkPolicy: TypeAlias = tuple[list[str], list[str], bool, str | None]
Stashed: TypeAlias = tuple[int | None, Text | None]
Plan: TypeAlias = tuple[
    list[PlannedNode],
    list[tuple[int, int]],
    list[Stashed],
    list[str],
    bool,
    tuple[list[int], list[int], bool, bool],
]
Planner: TypeAlias = Callable[
    [
        list[Node],
        list[tuple[int, list[str]]],
        list[str],
        list[tuple[object, object | None]],
        list[EmojiCatalog | None],
        EmoticonCatalog | None,
        UnicodeEmojiCatalog | None,
        LinkPolicy | None,
        ChannelInputs | None,
        MentionInputs | None,
    ],
    Plan | None,
]

MediaPlanner: TypeAlias = Callable[
    [
        list[Node],
        list[tuple[int, list[str]]],
        list[str],
        list[tuple[object, object | None]],
        list[EmojiCatalog | None],
        EmoticonCatalog | None,
        UnicodeEmojiCatalog | None,
        LinkPolicy | None,
        ChannelInputs | None,
        MentionInputs | None,
        MediaInputs | None,
    ],
    tuple[Plan, list[str], bool] | None,
]

HtmlPlanner: TypeAlias = Callable[
    [
        list[Node],
        list[tuple[int, list[str]]],
        list[str],
        list[tuple[object, object | None]],
        list[EmojiCatalog | None],
        EmoticonCatalog | None,
        UnicodeEmojiCatalog | None,
        LinkPolicy | None,
        ChannelInputs | None,
        MentionInputs | None,
        MediaInputs | None,
        int,
    ],
    tuple[Plan, list[str], bool, list[str]] | None,
]


AutolinkPlanner: TypeAlias = Callable[
    [
        list[Node],
        list[tuple[int, list[str]]],
        list[str],
        list[tuple[object, object | None]],
        list[EmojiCatalog | None],
        EmoticonCatalog | None,
        UnicodeEmojiCatalog | None,
        LinkPolicy | None,
        ChannelInputs | None,
        MentionInputs | None,
        MediaInputs | None,
        int,
        AutolinkSpec,
    ],
    tuple[Plan, list[str], bool, list[str]] | None,
]


class RegistryInternals(Protocol):
    _data: dict[str, object]
    _priority: list[tuple[str, float]]
    _is_sorted: object


_REGISTRY_CALLBACKS = {
    name: getattr(util.Registry, name) for name in ("__iter__", "__getitem__", "__len__", "_sort")
}
_PRIORITY_ITEM_TYPE = util._PriorityItem  # type: ignore[attr-defined] # Missing from upstream stubs.
_ENTITY_CALLBACKS = (
    inlinepatterns.HtmlInlineProcessor.unescape,
    inlinepatterns.HtmlInlineProcessor.backslash_unescape,
    util.HtmlStash.store,
    util.HtmlStash.get_placeholder,
)
_ENTITY_PLACEHOLDER_RE = util.INLINE_PLACEHOLDER_RE
_ENTITY_UNESCAPE_RE = UnescapeTreeprocessor.RE

_SURROGATE_RE = re.compile("[\ud800-\udfff]")
_EMPHASIS = {
    "strong,em": (2, r"(\*\*\*)(?!\s+)([^\*^\n]+)(?<!\s)\*\*\*"),
    "strong": (3, r"(\*\*)([^\n]+?)\2"),
    "em": (4, r"(\*)(?!\s+)([^\*^\n]+)(?<!\s)\*"),
    "del": (5, r"(?<!~)(\~\~)([^~\n]+?)(\~\~)(?!~)"),
}


def try_run(
    processor: "InlineProcessor",
    root: Element,
    ancestors: list[str] | None,
    planner: Planner,
    media_planner: "MediaPlanner | None" = None,
    html_planner: "HtmlPlanner | None" = None,
    autolink_planner: "AutolinkPlanner | None" = None,
) -> bool:
    from zerver.lib import markdown
    from zerver.lib.emoji import EMOTICON_CONVERSIONS, EMOTICON_RE
    from zerver.lib.markdown import (
        TEXT_PRESENTATION_RE,
        AudioInlineProcessor,
        AutoLink,
        BacktickInlineProcessor,
        DbData,
        Emoji,
        EmoticonTranslation,
        ImageInlineProcessor,
        LinkInlineProcessor,
        StreamPattern,
        StreamTopicMessagePattern,
        StreamTopicPattern,
        Tex,
        Timestamp,
        UnicodeEmoji,
        UserGroupMentionPattern,
        UserMentionPattern,
        ZulipMarkdown,
        _native_channel_patterns,
        _native_channel_topic_display,
        _native_emoji_callbacks,
        _native_inline_handlers,
        _native_link_callbacks,
        _native_link_patterns,
        _native_media_pattern,
        _native_mention_patterns,
        _native_timestamp_types,
        _native_unicode_emoji_patterns,
        codepoint_to_name,
        make_emoji,
        make_realm_emoji,
        name_to_codepoint,
    )
    from zerver.lib.markdown.inline_stash import (
        InlineProcessor,
        _inline_engine_callbacks,
        _python_find_placeholder,
        _python_placeholder_pattern,
    )

    if type(processor) is not InlineProcessor or any(
        getattr(getattr(processor, "_InlineProcessor" + name), "__func__", None) is not callback
        for name, callback in {
            **_inline_engine_callbacks,
            "__findPlaceholder": _python_find_placeholder,
        }.items()
    ):
        return False
    if (
        processor._InlineProcessor__placeholder_prefix != "\x02klzzwxh:"  # type: ignore[attr-defined] # Incomplete upstream stubs.
        or processor._InlineProcessor__placeholder_re is not _python_placeholder_pattern  # type: ignore[attr-defined] # Incomplete upstream stubs.
        or util.INLINE_PLACEHOLDER != "\x02klzzwxh:%s\x03"
        or type(processor.inlinePatterns) is not util.Registry
        or (ancestors is not None and type(ancestors) is not list)
        or any(type(tag) is not str or _SURROGATE_RE.search(tag) for tag in ancestors or [])
    ):
        return False

    registry = processor.inlinePatterns
    state = cast(RegistryInternals, registry)
    if any(
        getattr(getattr(registry, name), "__func__", None) is not callback
        for name, callback in _REGISTRY_CALLBACKS.items()
    ):
        return False
    data: object = state._data
    priorities: object = state._priority
    if (
        type(data) is not dict
        or type(priorities) is not list
        or type(state._is_sorted) is not bool
        or type(TEXT_PRESENTATION_RE) is not regex.Pattern
    ):
        return False
    if any(type(name) is not str for name in data) or any(
        type(item) is not _PRIORITY_ITEM_TYPE
        or type(item[0]) is not str
        or type(item[1]) not in (int, float)
        or item[0] not in data
        for item in priorities
    ):
        return False
    priorities = cast(list[tuple[str, float]], priorities)
    ordered = (
        priorities
        if state._is_sorted
        else sorted(priorities, key=lambda item: item[1], reverse=True)
    )
    patterns: list[tuple[int, list[str]]] = []
    guards: list[tuple[object, object | None]] = []
    emoji_catalogs: list[EmojiCatalog | None] = []
    emoticon_catalog = None
    unicode_emoji_catalog = None
    link_policy = None
    has_channels = False
    has_mentions = False
    has_media = False
    has_entities = False
    autolink_spec = None
    for name, _ in ordered:
        pattern = cast(inlinepatterns.Pattern, data[name])
        callbacks = _native_inline_handlers.get(type(pattern))
        if callbacks is None or any(
            getattr(getattr(pattern, name), "__func__", None) is not callback
            for name, callback in zip(
                ("handleMatch", "getCompiledRegExp", "type"), callbacks, strict=True
            )
        ):
            return False
        excludes = pattern.ANCESTOR_EXCLUDES
        if type(excludes) not in (tuple, list) or any(
            type(tag) is not str or _SURROGATE_RE.search(tag) for tag in excludes
        ):
            return False
        wrapped: object = pattern.compiled_re
        compiled = wrapped
        if type(wrapped) in (BacktickPattern, EmphasisPattern, TexPattern):
            compiled = cast(BacktickPattern | EmphasisPattern | TexPattern, wrapped).fallback
        if type(compiled) not in (re.Pattern, regex.Pattern):
            return False
        expression = cast(re.Pattern[str] | regex.Pattern[str], compiled)
        kind = 0
        catalog = None
        if type(pattern) is BacktickInlineProcessor:
            if (
                expression.pattern != inlinepatterns.BACKTICK_RE
                or pattern.tag != "code"
                or pattern.ESCAPED_BSLASH != "\x0292\x03"
            ):
                return False
            kind = 1
        elif type(pattern) in (inlinepatterns.SimpleTagPattern, inlinepatterns.DoubleTagPattern):
            tag = cast(inlinepatterns.SimpleTagPattern, pattern).tag
            spec = _EMPHASIS.get(tag)
            if spec is None or expression.pattern != "^(.*?)" + spec[1] + "(.*)$":
                return False
            if (type(pattern) is inlinepatterns.DoubleTagPattern) != (tag == "strong,em"):
                return False
            kind = spec[0]
        elif type(pattern) is inlinepatterns.SimpleTextInlineProcessor:
            if expression.pattern != inlinepatterns.NOT_STRONG_RE:
                return False
            kind = 6
        elif type(pattern) is inlinepatterns.SubstituteTagInlineProcessor:
            if expression.pattern != r"\n" or pattern.tag != "br":
                return False
            kind = 7
        elif type(pattern) is inlinepatterns.HtmlInlineProcessor and html_planner is not None:
            if expression.pattern == r"(&(?:\#[0-9]+|\#x[0-9a-fA-F]+|[a-zA-Z0-9]+);)":
                trees = cast(RegistryInternals, processor.md.treeprocessors)
                if (
                    pattern.md is not processor.md
                    or type(processor.md.treeprocessors) is not util.Registry
                    or type(trees._data) is not dict
                    or trees._data.get("inline") is not processor
                    or type(trees._data.get("unescape")) is not UnescapeTreeprocessor
                    or cast(UnescapeTreeprocessor, trees._data["unescape"]).RE
                    is not _ENTITY_UNESCAPE_RE
                    or util.INLINE_PLACEHOLDER_RE is not _ENTITY_PLACEHOLDER_RE
                    or tuple(
                        getattr(getattr(pattern, name), "__func__", None)
                        for name in ("unescape", "backslash_unescape")
                    )
                    != _ENTITY_CALLBACKS[:2]
                    or type(processor.md.htmlStash) is not util.HtmlStash
                    or tuple(
                        getattr(getattr(processor.md.htmlStash, name), "__func__", None)
                        for name in ("store", "get_placeholder")
                    )
                    != _ENTITY_CALLBACKS[2:]
                    or util.HTML_PLACEHOLDER != "\x02wzxhzdk:%s\x03"
                    or type(processor.md.htmlStash.html_counter) is not int
                    or not 0 <= processor.md.htmlStash.html_counter <= 1_000_000
                    or type(processor.md.htmlStash.rawHtmlBlocks) is not list
                ):
                    return False
                kind = 20
                has_entities = True
        elif (
            type(pattern) is Timestamp and sys.implementation.name == "cpython" and is_python_3_12()
        ):
            if (
                expression.pattern != r"^(.*?)<time:(?P<time>[^>]*?)>(.*)$"
                or vars(markdown).get("datetime") is not _native_timestamp_types[0]
                or vars(markdown).get("timezone") is not _native_timestamp_types[1]
                or vars(markdown).get("Element") is not _native_timestamp_types[2]
                or util.AtomicString is not _native_timestamp_types[3]
            ):
                return False
            kind = 19
        elif type(pattern) in (Emoji, EmoticonTranslation):
            renderer = cast(Emoji | EmoticonTranslation, pattern).zmd
            if (
                expression.pattern
                != "^(.*?)"
                + (r"(?P<syntax>:[\w\-\+]+:)" if type(pattern) is Emoji else EMOTICON_RE)
                + "(.*)$"
                or make_emoji is not _native_emoji_callbacks[0]
                or make_realm_emoji is not _native_emoji_callbacks[1]
                or type(renderer) is not ZulipMarkdown
                or renderer is not processor.md
                or type(name_to_codepoint) is not dict
                or any(
                    type(key) is not str
                    or type(value) is not str
                    or _SURROGATE_RE.search(key)
                    or _SURROGATE_RE.search(value)
                    for key, value in name_to_codepoint.items()
                )
            ):
                return False
            db_data = renderer.zulip_db_data
            if db_data is not None and type(db_data) is not DbData:
                return False
            if type(pattern) is EmoticonTranslation:
                if (
                    markdown.translate_emoticons is not _native_emoji_callbacks[2]
                    or type(EMOTICON_CONVERSIONS) is not dict
                    or any(
                        type(key) is not str
                        or not key
                        or _SURROGATE_RE.search(key)
                        or type(value) is not str
                        or _SURROGATE_RE.search(value)
                        or "\\" in value
                        for key, value in EMOTICON_CONVERSIONS.items()
                    )
                    or (
                        db_data is not None
                        and type(cast(object, db_data.translate_emoticons)) is not bool
                    )
                    or r"(?<![^,.;?!()\[\] \"'\n\t])(?P<emoticon>("
                    + r")|(".join(re.escape(key) for key in EMOTICON_CONVERSIONS)
                    + r"))(?![^,.;?!()\[\] \"'\n\t])"
                    != EMOTICON_RE
                ):
                    return False
                if db_data is not None and db_data.translate_emoticons:
                    emoticon_catalog = (list(EMOTICON_CONVERSIONS.items()), name_to_codepoint)
                kind = 9
            else:
                kind = 8
                active = {} if db_data is None else db_data.active_realm_emoji
                if type(active) is not dict or any(
                    type(name) is not str
                    or _SURROGATE_RE.search(name)
                    or type(info) is not dict
                    or type(info.get("source_url")) is not str
                    or _SURROGATE_RE.search(info["source_url"])
                    for name, info in active.items()
                ):
                    return False
                catalog = (
                    name_to_codepoint,
                    {name: info["source_url"] for name, info in active.items()},
                )
        elif type(pattern) is UnicodeEmoji:
            if (
                expression is not _native_unicode_emoji_patterns[0]
                or TEXT_PRESENTATION_RE is not _native_unicode_emoji_patterns[1]
                or type(pattern.zmd) is not ZulipMarkdown
                or pattern.zmd is not processor.md
                or make_emoji is not _native_emoji_callbacks[0]
                or markdown.emoji_to_hex_codepoint is not _native_emoji_callbacks[3]
                or markdown.unqualify_emoji is not _native_emoji_callbacks[4]
                or type(regex.__version__) is not str
                or _SURROGATE_RE.search(regex.__version__)
                or type(codepoint_to_name) is not dict
                or any(
                    type(key) is not str
                    or type(value) is not str
                    or _SURROGATE_RE.search(key)
                    or _SURROGATE_RE.search(value)
                    for key, value in codepoint_to_name.items()
                )
                or type(regex.__version__) is not str
                or _SURROGATE_RE.search(regex.__version__)
                or type(codepoint_to_name) is not dict
                or any(
                    type(key) is not str
                    or type(value) is not str
                    or _SURROGATE_RE.search(key)
                    or _SURROGATE_RE.search(value)
                    for key, value in codepoint_to_name.items()
                )
            ):
                return False
            unicode_emoji_catalog = (regex.__version__, codepoint_to_name)
            kind = 10
        elif type(pattern) in (UserMentionPattern, UserGroupMentionPattern):
            if not native_mentions.standard_pattern(
                cast(UserMentionPattern | UserGroupMentionPattern, pattern),
                processor.md,
                expression,
            ):
                return False
            kind = 17 if type(pattern) is UserMentionPattern else 18
            has_mentions = True
        elif type(pattern) in (StreamPattern, StreamTopicPattern, StreamTopicMessagePattern):
            channel_pattern = cast(
                StreamPattern | StreamTopicPattern | StreamTopicMessagePattern, pattern
            )
            kind = 14 + (StreamPattern, StreamTopicPattern, StreamTopicMessagePattern).index(
                type(channel_pattern)
            )
            if (
                compiled is not _native_channel_patterns[kind - 14]
                or type(vars(markdown).get("TOPIC_LINK_SYNTAX_FOR_DISPLAY")) is not str
                or _native_channel_topic_display
                != vars(markdown).get("TOPIC_LINK_SYNTAX_FOR_DISPLAY")
                or not native_channels.standard_pattern(
                    channel_pattern, cast(ZulipMarkdown, processor.md)
                )
            ):
                return False
            has_channels = True
        elif (
            type(pattern)
            in (
                LinkInlineProcessor,
                AudioInlineProcessor,
                ImageInlineProcessor,
                AutoLink,
            )
            and is_python_3_12()
        ):
            from django.conf import settings

            link_pattern = cast(
                LinkInlineProcessor | AudioInlineProcessor | ImageInlineProcessor | AutoLink,
                pattern,
            )
            renderer = link_pattern.zmd
            auto_pattern = type(pattern) is AutoLink
            if auto_pattern and autolink_planner is None:
                guards.append((compiled, None))
                patterns.append((0, [tag.lower() for tag in excludes]))
                emoji_catalogs.append(None)
                continue
            if auto_pattern:
                autolink_spec = native_autolinks.snapshot(cast(AutoLink, pattern))
                if autolink_spec is None:
                    return False
            media_pattern = type(pattern) in (AudioInlineProcessor, ImageInlineProcessor)
            if media_pattern and not native_media.standard_pattern(
                cast(AudioInlineProcessor | ImageInlineProcessor, pattern)
            ):
                return False
            if (
                type(renderer) is not ZulipMarkdown
                or renderer is not processor.md
                or pattern.md is not renderer
                or markdown.sanitize_url is not _native_link_callbacks[6]
                or markdown.rewrite_local_links_to_relative is not _native_link_callbacks[7]
                or vars(markdown).get("urlsplit") is not _native_link_callbacks[8]
                or vars(markdown).get("urlunsplit") is not _native_link_callbacks[9]
                or (
                    not auto_pattern
                    and (
                        expression.pattern
                        != (_native_media_pattern if media_pattern else _native_link_patterns[2])
                        or tuple(
                            getattr(getattr(pattern, name), "__func__", None)
                            for name in ("getText", "getLink", "unescape")
                        )
                        != _native_link_callbacks[:3]
                        or (
                            not media_pattern
                            and getattr(
                                cast(LinkInlineProcessor, pattern).zulip_specific_link_changes,
                                "__func__",
                                None,
                            )
                            is not _native_link_callbacks[3]
                        )
                        or inlinepatterns.dequote is not _native_link_callbacks[4]
                        or inlinepatterns.LinkInlineProcessor.handleMatch
                        is not _native_link_callbacks[5]
                        or cast(LinkInlineProcessor, link_pattern).RE_LINK
                        is not _native_link_patterns[0]
                        or cast(LinkInlineProcessor, link_pattern).RE_TITLE_CLEAN
                        is not _native_link_patterns[1]
                    )
                )
                or type(markdown.allowed_schemes) not in (tuple, list)
                or type(urlparse.uses_netloc) is not list
                or any(
                    type(value) is not str or _SURROGATE_RE.search(value)
                    for value in (*markdown.allowed_schemes, *urlparse.uses_netloc)
                )
                or type(settings.ENABLE_FILE_LINKS) is not bool
            ):
                return False
            db_data = renderer.zulip_db_data
            if db_data is not None and (
                type(db_data) is not DbData
                or type(db_data.realm_url) is not str
                or _SURROGATE_RE.search(db_data.realm_url)
            ):
                return False
            trees = cast(RegistryInternals, renderer.treeprocessors)
            if type(renderer.treeprocessors) is not util.Registry or type(trees._data) is not dict:
                return False
            link_policy = (
                list(markdown.allowed_schemes),
                urlparse.uses_netloc[:],
                settings.ENABLE_FILE_LINKS,
                None if db_data is None else db_data.realm_url,
            )
            if trees._data.get("inline") is processor:
                kind = (
                    21
                    if auto_pattern
                    else 12
                    if type(pattern) is AudioInlineProcessor
                    else 13
                    if media_pattern
                    else 11
                )
                has_media |= media_pattern
        if (
            kind
            and kind not in (10, 14, 15, 16, 17, 18, 21)
            and (type(compiled) is not re.Pattern or expression.flags != re.DOTALL | re.UNICODE)
        ):
            return False
        if type(wrapped) is BacktickPattern and type(pattern) is not BacktickInlineProcessor:
            return False
        if type(wrapped) is EmphasisPattern and (
            not isinstance(pattern, inlinepatterns.SimpleTagPattern) or wrapped.kind != pattern.tag
        ):
            return False
        if type(wrapped) is TexPattern and type(pattern) is not Tex:
            return False
        patterns.append((kind, [tag.lower() for tag in excludes]))
        guards.append((compiled, TEXT_PRESENTATION_RE if type(pattern) is UnicodeEmoji else None))
        emoji_catalogs.append(catalog)

    if type(root) is not Element:
        return False
    originals = [root]
    indices = {root: 0}
    nodes: list[Node] = []
    size = 0
    for node in originals:
        if len(originals) > 20_000 or type(node) is not Element or type(node.tag) is not str:
            return False
        if any(
            text is not None
            and (type(text) not in (str, util.AtomicString) or _SURROGATE_RE.search(text))
            for text in (node.tag, node.text, node.tail)
        ):
            return False
        size += len(node.tag) + len(node.text or "") + len(node.tail or "")
        if size > 1_000_000:
            return False
        children = []
        for child in node:
            if type(child) is not Element:
                return False
            if child not in indices:
                indices[child] = len(originals)
                originals.append(child)
            children.append(indices[child])
        nodes.append(
            (
                node.tag,
                node.tag.lower(),
                None
                if node.text is None
                else (str(node.text), isinstance(node.text, util.AtomicString)),
                None
                if node.tail is None
                else (str(node.tail), isinstance(node.tail, util.AtomicString)),
                children,
            )
        )
    channel_inputs = None
    if has_channels and any(
        "#**" in (text[0] if text is not None else "")
        for node in nodes
        for text in (node[2], node[3])
    ):
        channel_inputs = native_channels.snapshot(cast(ZulipMarkdown, processor.md))
        if channel_inputs is None:
            return False
    mention_inputs = None
    if has_mentions and any(
        expression.search(text[0])
        for node in nodes
        for text in (node[2], node[3])
        if text is not None
        for expression in _native_mention_patterns
    ):
        mention_inputs = native_mentions.snapshot(
            cast(ZulipMarkdown, processor.md),
            [text[0] for node in nodes for text in (node[2], node[3]) if text is not None],
        )
        if mention_inputs is None:
            return False
    media_inputs = None
    if has_media and any(
        "![" in text[0] for node in nodes for text in (node[2], node[3]) if text is not None
    ):
        if media_planner is None:
            return False
        media_inputs = native_media.snapshot(cast(ZulipMarkdown, processor.md))
        if media_inputs is None:
            return False
    arguments = (
        nodes,
        patterns,
        ancestors or [],
        guards,
        emoji_catalogs,
        emoticon_catalog,
        unicode_emoji_catalog,
        link_policy,
        channel_inputs,
        mention_inputs,
    )
    paths: list[str] = []
    has_image = False
    html_blocks: list[str] = []
    plan: Plan | None
    if autolink_spec is not None:
        assert autolink_planner is not None
        autolink_plan = autolink_planner(
            *arguments,
            media_inputs,
            processor.md.htmlStash.html_counter if has_entities else 0,
            autolink_spec,
        )
        if autolink_plan is None:
            return False
        plan, paths, has_image, html_blocks = autolink_plan
    elif has_entities:
        assert html_planner is not None
        html_plan = html_planner(*arguments, media_inputs, processor.md.htmlStash.html_counter)
        if html_plan is None:
            return False
        plan, paths, has_image, html_blocks = html_plan
    elif media_inputs is None:
        plan = planner(*arguments)
    else:
        assert media_planner is not None
        media_plan = media_planner(*arguments, media_inputs)
        if media_plan is None:
            return False
        plan, paths, has_image = media_plan
    if plan is None:
        return False
    updates, parents, stash, final_ancestors, registry_used, mentions = plan
    elements = originals + [Element(node[0], dict(node[5])) for node in updates[len(originals) :]]

    def restore(text: Text | None) -> str | None:
        if text is None:
            return None
        value, atomic = text
        return util.AtomicString(value) if atomic else value

    for element, (_, _, text, tail, children, _) in zip(elements, updates, strict=True):
        element.text = restore(text)
        element.tail = restore(tail)
        element[:] = [elements[child] for child in children]
    if registry_used:
        state._priority[:] = ordered
        state._is_sorted = True
    processor.stashed_nodes = {
        f"{index:04}": elements[node] if node is not None else cast(str, restore(text))
        for index, (node, text) in enumerate(stash)
    }
    processor.parent_map = {elements[node]: elements[parent] for node, parent in parents}
    processor.ancestors = final_ancestors
    if any(mentions):
        rendering = cast(ZulipMarkdown, processor.md).zulip_rendering_result
        users, groups, channel, topic = mentions
        rendering.mentions_user_ids.update(users)
        rendering.mentions_user_group_ids.update(groups)
        rendering.mentions_stream_wildcard |= channel
        rendering.mentions_topic_wildcard |= topic
    if media_inputs is not None:
        rendering = cast(ZulipMarkdown, processor.md).zulip_rendering_result
        rendering.potential_attachment_path_ids.extend(paths)
        rendering.has_image |= has_image
    if html_blocks:
        processor.md.htmlStash.rawHtmlBlocks.extend(html_blocks)
        processor.md.htmlStash.html_counter += len(html_blocks)
    return True

# Zulip's main Markdown implementation.  See docs/subsystems/markdown.md for
# detailed documentation on our Markdown syntax.
import logging
import os
import re as re
import time
from collections import deque
from collections.abc import Callable
from dataclasses import dataclass
from datetime import datetime, timezone
from functools import lru_cache
from importlib import import_module
from re import Match, Pattern
from typing import Generic, Literal, Optional, TypeAlias, TypedDict, TypeVar, cast
from urllib import parse as urlparse
from urllib.parse import parse_qs, parse_qsl, urlencode, urljoin, urlunsplit
from urllib.parse import urlsplit as urlsplit
from xml.etree.ElementTree import Element, SubElement

import ahocorasick
import markdown
import markdown.blockprocessors
import markdown.inlinepatterns
import markdown.postprocessors
import markdown.preprocessors
import markdown.treeprocessors
import markdown.util
import re2
import regex
import uri_template
from django.conf import settings
from markdown.blockparser import BlockParser
from markdown.extensions import codehilite, nl2br, sane_lists
from tlds import tld_set
from typing_extensions import Self, override

from zerver.lib import camo, mention, url_encoding
from zerver.lib.alert_words import AlertWordAutomaton
from zerver.lib.camo import get_camo_url
from zerver.lib.emoji import EMOTICON_RE
from zerver.lib.emoji import codepoint_to_name as codepoint_to_name
from zerver.lib.emoji import name_to_codepoint as name_to_codepoint
from zerver.lib.emoji import translate_emoticons as translate_emoticons
from zerver.lib.emoji_utils import emoji_to_hex_codepoint as emoji_to_hex_codepoint
from zerver.lib.emoji_utils import unqualify_emoji as unqualify_emoji
from zerver.lib.exceptions import MarkdownRenderingError
from zerver.lib.markdown import (
    channel_links,
    emphasis,
    fenced_code,
    native_preview_urls,
    native_topic_links,
    postprocessing,
)
from zerver.lib.markdown.code_blocks import CodeBlockProcessor, EmptyBlockProcessor
from zerver.lib.markdown.fenced_code import parse_fence_line
from zerver.lib.markdown.inline_code import BacktickMatch, backtick_pattern
from zerver.lib.markdown.inline_stash import InlineProcessor
from zerver.lib.markdown.list_indent_layout import run_list_indent_layout
from zerver.lib.markdown.list_layout import run_list_layout
from zerver.lib.markdown.prettify import PrettifyTreeprocessor
from zerver.lib.markdown.serialization import to_html_string
from zerver.lib.markdown.tables import TableExtension
from zerver.lib.markdown.tex_syntax import tex_pattern
from zerver.lib.markdown.unescape import UnescapeTreeprocessor
from zerver.lib.markdown.whitespace import ZulipNormalizeWhitespace
from zerver.lib.mention import (
    BEFORE_LINK_PRODUCING_MENTION_ALLOWED_REGEX,
    ChannelTopicInfo,
    FullNameInfo,
    MentionBackend,
    MentionData,
    get_user_group_mention_display_name,
)
from zerver.lib.mime_types import AUDIO_INLINE_MIME_TYPES, guess_type
from zerver.lib.native_backend import load_native_contract
from zerver.lib.per_request_cache import cache_for_current_request
from zerver.lib.subdomains import is_static_or_current_realm_url
from zerver.lib.tex import render_tex
from zerver.lib.thumbnail import (
    AttachmentData,
    manifest_and_get_user_upload_previews,
    rewrite_thumbnailed_images,
)
from zerver.lib.timeout import unsafe_timeout
from zerver.lib.topic_link_util import TOPIC_LINK_SYNTAX_FOR_DISPLAY
from zerver.lib.types import LinkifierDict
from zerver.lib.url_encoding import encode_channel as encode_channel
from zerver.lib.url_encoding import encode_hash_component as encode_hash_component
from zerver.lib.url_preview.types import UrlEmbedData, UrlOEmbedData
from zerver.models import Message as Message
from zerver.models import Realm, UserProfile
from zerver.models.groups import NamedUserGroup, SystemGroups
from zerver.models.linkifiers import linkifiers_for_realm
from zerver.models.realm_emoji import EmojiInfo, get_name_keyed_dict_for_active_realm_emoji
from zerver.models.streams import StreamTopicsPolicyEnum as StreamTopicsPolicyEnum

ReturnT = TypeVar("ReturnT")

_rust_tex_handlers = (
    None
    if os.environ.get("ZULIP_RUST_MARKDOWN_TEX_HANDLERS") == "0"
    else load_native_contract("ZULIP_RUST_MARKDOWN_TEX_HANDLERS", "MARKDOWN_INLINE_TEX_HANDLER_API")
)

_rust_markdown_upload_paths = (
    import_module("_zulip_backend")
    if os.environ.get("ZULIP_RUST_MARKDOWN_UPLOAD_PATHS") == "1"
    else None
)
_rust_prepared_markdown_channel_references = load_native_contract(
    "ZULIP_RUST_PREPARED_MARKDOWN_CHANNEL_REFERENCES", "PREPARED_MARKDOWN_CHANNEL_REFERENCES_API"
)
_possible_prepared_markdown_channel_references = getattr(
    _rust_prepared_markdown_channel_references, "possible_markdown_channel_references", None
)
_rust_markdown_channel_links = (
    import_module("_zulip_backend")
    if os.environ.get("ZULIP_RUST_MARKDOWN_CHANNEL_LINKS") == "1"
    else None
)
_attachment_link_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_MARKDOWN_ATTACHMENT_LINK", "PREPARED_MARKDOWN_ATTACHMENT_LINK_API"
)
_rust_markdown_lists = load_native_contract("ZULIP_RUST_MARKDOWN_LISTS", "MARKDOWN_LISTS_API")
_rust_markdown_blockquotes = load_native_contract(
    "ZULIP_RUST_MARKDOWN_BLOCKQUOTES", "MARKDOWN_BLOCKQUOTES_API"
)
_rust_prepared_markdown_list_start = load_native_contract(
    "ZULIP_RUST_PREPARED_MARKDOWN_LIST_START", "PREPARED_MARKDOWN_LIST_START_API"
)
_starts_prepared_markdown_list = getattr(
    _rust_prepared_markdown_list_start, "starts_markdown_list", None
)
_rust_markdown_list_blocks = (
    import_module("_zulip_backend")
    if os.environ.get("ZULIP_RUST_MARKDOWN_LIST_BLOCKS") == "1"
    else None
)
_rust_prepared_markdown_list_detab = load_native_contract(
    "ZULIP_RUST_PREPARED_MARKDOWN_LIST_DETAB", "PREPARED_MARKDOWN_LIST_DETAB_API"
)
_detab_prepared_markdown_list = getattr(
    _rust_prepared_markdown_list_detab, "detab_markdown_list", None
)
_rust_prepared_markdown_list_parent = load_native_contract(
    "ZULIP_RUST_PREPARED_MARKDOWN_LIST_PARENT", "PREPARED_MARKDOWN_LIST_PARENT_API"
)
_select_prepared_markdown_list_parent = getattr(
    _rust_prepared_markdown_list_parent, "select_prepared_markdown_list_parent", None
)
_rust_markdown_list_indent = (
    import_module("_zulip_backend")
    if os.environ.get("ZULIP_RUST_MARKDOWN_LIST_INDENT") == "1"
    else None
)
_rust_markdown_horizontal_rules = load_native_contract(
    "ZULIP_RUST_MARKDOWN_HORIZONTAL_RULES", "MARKDOWN_HORIZONTAL_RULES_API"
)
_rust_markdown_paragraphs = load_native_contract(
    "ZULIP_RUST_MARKDOWN_PARAGRAPHS", "MARKDOWN_PARAGRAPHS_API"
)
_rust_markdown_headings = load_native_contract(
    "ZULIP_RUST_MARKDOWN_HEADINGS", "MARKDOWN_HEADINGS_API"
)
_rust_markdown_quote_mentions = (
    import_module("_zulip_backend")
    if os.environ.get("ZULIP_RUST_MARKDOWN_QUOTE_MENTIONS") == "1"
    else None
)
_rust_prepared_quote_mentions = load_native_contract(
    "ZULIP_RUST_PREPARED_QUOTE_MENTIONS", "PREPARED_QUOTE_MENTION_API"
)
_rust_prepared_user_mention_fields = load_native_contract(
    "ZULIP_RUST_PREPARED_USER_MENTION_FIELDS", "PREPARED_USER_MENTION_FIELDS_API"
)
_rust_prepared_group_mention_fields = load_native_contract(
    "ZULIP_RUST_PREPARED_GROUP_MENTION_FIELDS", "PREPARED_GROUP_MENTION_FIELDS_API"
)
_rust_markdown_inline_mentions = (
    import_module("_zulip_backend")
    if os.environ.get("ZULIP_RUST_MARKDOWN_INLINE_MENTIONS") == "1"
    else None
)


# Taken from
# https://html.spec.whatwg.org/multipage/system-state.html#safelisted-scheme
html_safelisted_schemes = (
    "bitcoin",
    "geo",
    "hansoft",
    "im",
    "irc",
    "ircs",
    "magnet",
    "mailto",
    "matrix",
    "obsidian",
    "mms",
    "news",
    "nntp",
    "openpgp4fpr",
    "sip",
    "sms",
    "smsto",
    "ssh",
    "tel",
    "urn",
    "webcal",
    "wtai",
    "xmpp",
    "zotero",
    "asanadesktop",
)
auto_linked_schemes = ["https?", "hansoft", "obsidian", "zotero", "asanadesktop"]
allowed_schemes = ("http", "https", "ftp", "file", "mid", *html_safelisted_schemes)


class LinkInfo(TypedDict):
    parent: Element
    title: str | None
    index: int | None
    remove: Element | None


@dataclass
class MessageRenderingResult:
    rendered_content: str
    mentions_topic_wildcard: bool
    mentions_stream_wildcard: bool
    mentions_user_ids: set[int]
    mentions_user_group_ids: set[int]
    alert_words: set[str]
    links_for_preview: set[str]
    user_ids_with_alert_words: set[int]
    potential_attachment_path_ids: list[str]
    thumbnail_spinners: set[str]
    has_image: bool
    has_link: bool


@dataclass
class DbData:
    mention_data: MentionData
    realm_url: str
    realm_alert_words_automaton: AlertWordAutomaton | None
    active_realm_emoji: dict[str, EmojiInfo]
    sent_by_bot: bool
    stream_names: dict[str, int]
    topic_info: dict[ChannelTopicInfo, int | None]
    translate_emoticons: bool
    user_upload_previews: AttachmentData


# Format version of the Markdown rendering; stored along with rendered
# messages so that we can efficiently determine what needs to be re-rendered
version = 1

_T = TypeVar("_T")
ElementStringNone: TypeAlias = Element | str | None

EMOJI_REGEX = r"(?P<syntax>:[\w\-\+]+:)"


def verbose_compile(pattern: str) -> Pattern[str]:
    return re.compile(
        rf"^(.*?){pattern}(.*?)$",
        re.DOTALL | re.VERBOSE,
    )


STREAM_LINK_REGEX = rf"""
                     {BEFORE_LINK_PRODUCING_MENTION_ALLOWED_REGEX} # Start after whitespace or specified chars
                     \#\*\*                         # and after hash sign followed by double asterisks
                         (?P<stream_name>[^\*]+)    # stream name can contain anything
                     \*\*                           # ends by double asterisks
                    """


@lru_cache(None)
def get_compiled_stream_link_regex() -> Pattern[str]:
    # Not using verbose_compile as it adds ^(.*?) and
    # (.*?)$ which cause extra overhead of matching
    # pattern which is not required.
    # With new InlineProcessor these extra patterns
    # are not required.
    return re.compile(
        STREAM_LINK_REGEX,
        re.DOTALL | re.VERBOSE,
    )


STREAM_TOPIC_LINK_REGEX = rf"""
                     {BEFORE_LINK_PRODUCING_MENTION_ALLOWED_REGEX}  # Start after whitespace or specified chars
                     \#\*\*                          # and after hash sign followed by double asterisks
                         (?P<stream_name>[^\*>]+)    # stream name can contain anything except >
                         >                           # > acts as separator
                         (?P<topic_name>[^\*]*)      # topic name can be an empty string or contain anything
                     \*\*                            # ends by double asterisks
                   """


@lru_cache(None)
def get_compiled_stream_topic_link_regex() -> Pattern[str]:
    # Not using verbose_compile as it adds ^(.*?) and
    # (.*?)$ which cause extra overhead of matching
    # pattern which is not required.
    # With new InlineProcessor these extra patterns
    # are not required.
    return re.compile(
        STREAM_TOPIC_LINK_REGEX,
        re.DOTALL | re.VERBOSE,
    )


STREAM_TOPIC_MESSAGE_LINK_REGEX = rf"""
                     {BEFORE_LINK_PRODUCING_MENTION_ALLOWED_REGEX}  # Start after whitespace or specified chars
                     \#\*\*                          # and after hash sign followed by double asterisks
                         (?P<stream_name>[^\*>]+)    # stream name can contain anything except >
                         >                           # > acts as separator
                         (?P<topic_name>[^\*]*)      # topic name can be an empty string or contain anything
                         @
                         (?P<message_id>\d+)         # message id
                     \*\*                            # ends by double asterisks
                   """


@lru_cache(None)
def get_compiled_stream_topic_message_link_regex() -> Pattern[str]:
    # Not using verbose_compile as it adds ^(.*?) and
    # (.*?)$ which cause extra overhead of matching
    # pattern which is not required.
    # With new InlineProcessor these extra patterns
    # are not required.
    return re.compile(
        STREAM_TOPIC_MESSAGE_LINK_REGEX,
        re.DOTALL | re.VERBOSE,
    )


@lru_cache(None)
def get_web_link_regex() -> Pattern[str]:
    # We create this one time, but not at startup.  So the
    # first message rendered in any process will have some
    # extra costs.  It's roughly 75ms to run this code, so
    # caching the value is super important here.

    return verbose_compile(
        web_link_regex(
            r"|".join(list_of_tlds()),
            r"|".join(auto_linked_schemes),
            settings.ENABLE_FILE_LINKS,
        )
    )


def web_link_regex(tlds: str, schemes_regex: str, enable_file_links: bool) -> str:
    # A link starts at a word boundary, and ends at space, punctuation, or end-of-input.
    #
    # We detect a URL either by the `https?://` or by building around the TLD.

    # In lieu of having a recursive regex (which python doesn't support) to match
    # arbitrary numbers of nested matching parenthesis, we manually build a regexp that
    # can match up to six
    # The inner_paren_contents chunk matches the innermore non-parenthesis-holding text,
    # and the paren_group matches text with, optionally, a matching set of parens
    inner_paren_contents = r"[^\s()\"]*"
    paren_group = r"""
                    [^\s()\"]*?            # Containing characters that won't end the URL
                    (?: \( %s \)           # and more characters in matched parens
                        [^\s()\"]*?        # followed by more characters
                    )*                     # zero-or-more sets of paired parens
                   """
    nested_paren_chunk = paren_group
    for i in range(6):
        nested_paren_chunk %= (paren_group,)
    nested_paren_chunk %= (inner_paren_contents,)

    file_links = r"| (?:file://(/[^/ ]*)+/?)" if enable_file_links else r""

    return rf"""
        (?<![^\s'"\(,:<\u0080-\U0010FFFF])    # Start after whitespace, specified chars, or multibyte chars
                             # (Double-negative lookbehind to allow start-of-string)
        (?P<url>             # Main group
            (?:(?:           # Domain part
                (?:{schemes_regex})://[\w.:@-]+?   # If it has a protocol, anything goes.
               |(?:                   # Or, if not, be more strict to avoid false-positives
                    (?:[\w-]+\.)+     # One or more domain components, separated by dots
                    (?:{tlds})        # TLDs
                )
            )
            (?:
                (?:/ {nested_paren_chunk} )      # A path, beginning with /; zero-to-6 sets of paired parens
                |
                (?: \? (?![)\"\s]|\Z) {nested_paren_chunk} ) # Query starting with ? (must not be trailing punctuation)
            )?)              # Path is optional
            | (?:[\w.-]+\@[\w.-]+\.[\w]+) # Email is separate, since it can't have a path
            {file_links}               # File path start with file:///, enable by setting ENABLE_FILE_LINKS=True
            | (?:bitcoin:[13][a-km-zA-HJ-NP-Z1-9]{{25,34}})  # Bitcoin address pattern, see https://mokagio.github.io/tech-journal/2014/11/21/regex-bitcoin.html
        )
        (?=                            # URL must be followed by (not included in group)
            [!:;\?\),\.\'\"\>]*         # Optional punctuation characters
            (?:\Z|\s)                  # followed by whitespace or end of string
        )
        """


def clear_web_link_regex_for_testing() -> None:
    # The link regex never changes in production, but our tests
    # try out both sides of ENABLE_FILE_LINKS, so we need
    # a way to clear it.
    get_web_link_regex.cache_clear()


markdown_logger = logging.getLogger()


def rewrite_local_links_to_relative(db_data: DbData | None, link: str) -> str:
    """If the link points to a local destination (e.g. #narrow/...),
    generate a relative link that will open it in the current window.
    """

    if db_data:
        realm_url_prefix = db_data.realm_url + "/"
        if link.startswith((realm_url_prefix + "#", realm_url_prefix + "user_uploads/")):
            return link.removeprefix(realm_url_prefix)

    return link


def maybe_add_attachment_path_id(url: str, zmd: "ZulipMarkdown") -> None:
    if _rust_markdown_upload_paths is not None:
        realm_host = None if zmd.zulip_realm is None else zmd.zulip_realm.host
        rust_path_id = _rust_markdown_upload_paths.local_markdown_upload_path(url, realm_host)
        if rust_path_id is not None:
            zmd.zulip_rendering_result.potential_attachment_path_ids.append(rust_path_id)
            return

    # Due to rewrite_local_links_to_relative, we need to
    # handle both relative URLs beginning with
    # `/user_uploads` and beginning with `user_uploads`.
    # This urllib construction converts the latter into
    # the former.
    parsed_url = urlsplit(urljoin("/", url))
    host = parsed_url.netloc

    if host != "" and (zmd.zulip_realm is None or host != zmd.zulip_realm.host):
        return

    if not parsed_url.path.startswith("/user_uploads/"):
        return

    path_id = parsed_url.path.removeprefix("/user_uploads/")
    zmd.zulip_rendering_result.potential_attachment_path_ids.append(path_id)


def url_embed_preview_enabled(
    message: Message | None = None, realm: Realm | None = None, no_previews: bool = False
) -> bool:
    if not settings.INLINE_URL_EMBED_PREVIEW:
        return False

    if no_previews:
        return False

    if realm is None and message is not None:
        realm = message.get_realm()

    if realm is None:
        # realm can be None for odd use cases
        # like generating documentation or running
        # test code
        return True

    return realm.inline_url_embed_preview


def image_preview_enabled(
    message: Message | None = None, realm: Realm | None = None, no_previews: bool = False
) -> bool:
    if not settings.INLINE_IMAGE_PREVIEW:
        return False

    if no_previews:
        return False

    if realm is None and message is not None:
        realm = message.get_realm()

    if realm is None:
        # realm can be None for odd use cases
        # like generating documentation or running
        # test code
        return True

    return realm.inline_image_preview


def list_of_tlds() -> list[str]:
    # Skip a few overly-common false-positives from file extensions
    common_false_positives = {"java", "md", "mov", "py", "zip"}
    return sorted(tld_set - common_false_positives, key=len, reverse=True)


def walk_tree(
    root: Element, processor: Callable[[Element], _T | None], stop_after_first: bool = False
) -> list[_T]:
    results = []
    queue = deque([root])

    while queue:
        currElement = queue.popleft()
        for child in currElement:
            queue.append(child)

            result = processor(child)
            if result is not None:
                results.append(result)
                if stop_after_first:
                    return results

    return results


@dataclass
class ElementFamily:
    grandparent: Element | None
    parent: Element
    child: Element
    in_blockquote: bool


T = TypeVar("T")


class ResultWithFamily(Generic[T]):
    family: ElementFamily
    result: T

    def __init__(self, family: ElementFamily, result: T) -> None:
        self.family = family
        self.result = result


class ElementPair:
    parent: Optional["ElementPair"]
    value: Element

    def __init__(self, parent: Optional["ElementPair"], value: Element) -> None:
        self.parent = parent
        self.value = value


def walk_tree_with_family(
    root: Element,
    processor: Callable[[Element], _T | None],
) -> list[ResultWithFamily[_T]]:
    results = []

    queue = deque([ElementPair(parent=None, value=root)])
    while queue:
        currElementPair = queue.popleft()
        for child in currElementPair.value:
            queue.append(ElementPair(parent=currElementPair, value=child))
            result = processor(child)
            if result is not None:
                if currElementPair.parent is not None:
                    grandparent_element = currElementPair.parent
                    grandparent: Element | None = grandparent_element.value
                else:
                    grandparent = None
                family = ElementFamily(
                    grandparent=grandparent,
                    parent=currElementPair.value,
                    child=child,
                    in_blockquote=has_blockquote_ancestor(currElementPair),
                )

                results.append(
                    ResultWithFamily(
                        family=family,
                        result=result,
                    )
                )

    return results


def has_blockquote_ancestor(element_pair: ElementPair | None) -> bool:
    if element_pair is None:
        return False
    elif element_pair.value.tag == "blockquote":
        return True
    else:
        return has_blockquote_ancestor(element_pair.parent)


class InlineImageProcessor(markdown.treeprocessors.Treeprocessor):
    """
    Rewrite inline img tags to serve external content via Camo.

    This rewrites all images, except ones that are served from the current
    realm or global STATIC_URL. This is to ensure that each realm only loads
    images that are hosted on that realm or by the global installation,
    avoiding information leakage to external domains or between realms. We need
    to disable proxying of images hosted on the same realm, because otherwise
    we will break images in /user_uploads/, which require authorization to
    view.
    """

    def __init__(self, zmd: "ZulipMarkdown") -> None:
        super().__init__(zmd)
        self.zmd = zmd

    @override
    def run(self, root: Element) -> None:
        # Get all URLs from the blob
        found_imgs = walk_tree(root, lambda e: e if e.tag == "img" else None)
        for img in found_imgs:
            url = img.get("src")
            assert url is not None
            if is_static_or_current_realm_url(url, self.zmd.zulip_realm):
                # Don't rewrite images on our own site (e.g. emoji, user uploads).
                continue
            img.set("src", get_camo_url(url))


class InlineVideoProcessor(markdown.treeprocessors.Treeprocessor):
    """
    Rewrite inline video tags to serve external content via Camo.

    This rewrites all video, except ones that are served from the current
    realm or global STATIC_URL. This is to ensure that each realm only loads
    videos that are hosted on that realm or by the global installation,
    avoiding information leakage to external domains or between realms. We need
    to disable proxying of videos hosted on the same realm, because otherwise
    we will break videos in /user_uploads/, which require authorization to
    view.
    """

    def __init__(self, zmd: "ZulipMarkdown") -> None:
        super().__init__(zmd)
        self.zmd = zmd

    @override
    def run(self, root: Element) -> None:
        # Get all URLs from the blob
        found_videos = walk_tree(root, lambda e: e if e.tag == "video" else None)
        for video in found_videos:
            url = video.get("src")
            assert url is not None
            if is_static_or_current_realm_url(url, self.zmd.zulip_realm):
                # Don't rewrite videos on our own site (e.g. user uploads).
                continue
            # The href= is still set to the non-Camo'd version, which
            # is used by clients to play the full video without
            # imposing load on the Camo server; this src is used to
            # load the initial thumbnail and metadata (through Camo)
            video.set("src", get_camo_url(url))


class BacktickInlineProcessor(markdown.inlinepatterns.BacktickInlineProcessor):
    """Return a `<code>` element containing the matching text."""

    def __init__(self, pattern: str) -> None:
        super().__init__(pattern)
        if pattern == markdown.inlinepatterns.BACKTICK_RE:
            self.compiled_re = backtick_pattern(self.compiled_re)

    @override
    def handleMatch(  # type: ignore[override] # https://github.com/python/mypy/issues/10197
        self, m: Match[str] | BacktickMatch, data: str
    ) -> tuple[Element | str | None, int | None, int | None]:
        if isinstance(m, BacktickMatch):
            if m.group(3):
                code = Element(self.tag)
                code.text = markdown.util.AtomicString(m.rendered_text)
                return code, m.start(), m.end()
            return m.rendered_text, m.start(), m.end()
        # Let upstream's implementation do its job as it is, we'll
        # just replace the text to not strip the group because it
        # makes it impossible to put leading/trailing whitespace in
        # an inline code span.
        el, _start, _end = ret = super().handleMatch(m, data)
        if el is not None and m.group(3):
            assert isinstance(el, Element)
            # upstream's code here is: m.group(3).strip() rather than m.group(3).
            el.text = markdown.util.AtomicString(markdown.util.code_escape(m.group(3)))
        return ret


# List from https://support.google.com/chromeos/bin/answer.py?hl=en&answer=183093
IMAGE_EXTENSIONS = [".bmp", ".gif", ".jpe", ".jpeg", ".jpg", ".png", ".webp"]


@dataclass
class DropboxInlineMediaInfo:
    # An file that we inline directly, using the link rewritten to point
    # at the raw file.
    type: Literal["image", "video"]
    media_url: str


@dataclass
class DropboxDeferredPreviewInfo:
    # We preview these via their OpenGraph image. That image is fetched
    # asynchronously by the embed_links worker rather than during
    # rendering, so no media_url is available here.
    type: Literal["folder", "file"]


_PREVIEW_URLSPLIT = urlsplit
_PREVIEW_URLJOIN = urljoin
_PREVIEW_PARSE_QS = parse_qs
_PREVIEW_PARSE_QSL = parse_qsl
_PREVIEW_URLENCODE = urlencode
_PREVIEW_RE_MATCH = re.match


class InlineInterestingLinkProcessor(markdown.treeprocessors.Treeprocessor):
    INLINE_PREVIEW_LIMIT_PER_MESSAGE = 24

    def __init__(self, zmd: "ZulipMarkdown") -> None:
        super().__init__(zmd)
        self.zmd = zmd

    def add_a(
        self,
        root: Element,
        image_url: str,
        link: str,
        title: str | None = None,
        desc: str | None = None,
        class_attr: str = "message_inline_image",
        data_id: str | None = None,
        insertion_index: int | None = None,
        already_thumbnailed: bool = False,
    ) -> None:
        desc = desc if desc is not None else ""

        # Update message.has_image attribute.
        if "message_inline_image" in class_attr:
            self.zmd.zulip_rendering_result.has_image = True

        if insertion_index is not None:
            div = Element("div")
            root.insert(insertion_index, div)
        else:
            div = SubElement(root, "div")

        div.set("class", class_attr)
        a = SubElement(div, "a")
        a.set("href", link)
        if title is not None:
            a.set("title", title)
        if data_id is not None:
            a.set("data-id", data_id)
        img = SubElement(a, "img")
        if image_url.startswith("/user_uploads/") and self.zmd.zulip_db_data:
            path_id = image_url.removeprefix("/user_uploads/")

            # We should have pulled the preview data for this image
            # (even if that's "no preview yet") from the database
            # before rendering; is_image should have enforced that.
            assert path_id in self.zmd.zulip_db_data.user_upload_previews.image_metadata
            metadata = self.zmd.zulip_db_data.user_upload_previews.image_metadata[path_id]

            # Insert a placeholder image spinner.  We post-process
            # this content (see rewrite_thumbnailed_images in
            # zerver.lib.thumbnail), looking specifically for this
            # tag, and may re-write it into the thumbnail URL if it
            # already exists when the message is sent.
            img.set("class", "image-loading-placeholder")
            img.set("src", "/static/images/loading/loader-black.svg")
            img.set(
                "data-original-dimensions",
                f"{metadata.original_width_px}x{metadata.original_height_px}",
            )
            if metadata.original_content_type:
                img.set(
                    "data-original-content-type",
                    metadata.original_content_type,
                )
        else:
            img.set("src", image_url)

    def add_oembed_data(self, root: Element, link: str, extracted_data: UrlOEmbedData) -> None:
        if extracted_data.image is None:
            # Don't add an embed if an image is not found
            return

        if extracted_data.type == "photo":
            self.add_a(
                root,
                image_url=extracted_data.image,
                link=link,
                title=extracted_data.title,
            )

        elif extracted_data.type == "video":
            self.add_a(
                root,
                image_url=extracted_data.image,
                link=link,
                title=extracted_data.title,
                desc=extracted_data.description,
                class_attr="embed-video message_inline_image",
                data_id=extracted_data.html,
                already_thumbnailed=True,
            )

    def add_embed(self, root: Element, link: str, extracted_data: UrlEmbedData) -> None:
        if isinstance(extracted_data, UrlOEmbedData):
            self.add_oembed_data(root, link, extracted_data)
            return

        if extracted_data.image is None:
            # Don't add an embed if an image is not found
            return

        container = SubElement(root, "div")
        container.set("class", "message_embed")

        img_link = get_camo_url(extracted_data.image)
        img = SubElement(container, "a")
        img.set(
            "style",
            'background-image: url("'
            + img_link.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\a ")
            + '")',
        )
        img.set("href", link)
        img.set("class", "message_embed_image")

        data_container = SubElement(container, "div")
        data_container.set("class", "data-container")

        if extracted_data.title:
            title_elm = SubElement(data_container, "div")
            title_elm.set("class", "message_embed_title")
            a = SubElement(title_elm, "a")
            a.set("href", link)
            a.set("title", extracted_data.title)
            a.text = extracted_data.title
        if extracted_data.description:
            description_elm = SubElement(data_container, "div")
            description_elm.set("class", "message_embed_description")
            description_elm.text = extracted_data.description

    def get_actual_image_url(self, url: str) -> str:
        if urlsplit is _PREVIEW_URLSPLIT and urljoin is _PREVIEW_URLJOIN:
            native = native_preview_urls.value(url, "github_image")
            if native is not None:
                return url if native[0] is None else native[0]

        # Add specific per-site cases to convert image-preview URLs to image URLs.
        # See https://github.com/zulip/zulip/issues/4658 for more information
        parsed_url = urlsplit(url)
        if parsed_url.netloc == "github.com" or parsed_url.netloc.endswith(".github.com"):
            # https://github.com/zulip/zulip/blob/main/static/images/logo/zulip-icon-128x128.png ->
            # https://raw.githubusercontent.com/zulip/zulip/main/static/images/logo/zulip-icon-128x128.png
            split_path = parsed_url.path.split("/")
            if len(split_path) > 3 and split_path[3] == "blob":
                return urljoin(
                    "https://raw.githubusercontent.com", "/".join(split_path[0:3] + split_path[4:])
                )

        return url

    def is_image(self, url: str) -> bool:
        if not self.zmd.image_preview_enabled:
            return False
        parsed_url = urlsplit(url)
        # remove HTML URLs which end with image extensions that cannot be shorted
        if parsed_url.netloc == "pasteboard.co":
            return False

        # Check against the previews we generated -- if we didn't have
        # a row for the ImageAttachment, then its header didn't parse
        # as a valid image type which libvips handles.
        if url.startswith("/user_uploads/") and self.zmd.zulip_db_data:
            path_id = url.removeprefix("/user_uploads/")
            return path_id in self.zmd.zulip_db_data.user_upload_previews.image_metadata

        return any(parsed_url.path.lower().endswith(ext) for ext in IMAGE_EXTENSIONS)

    def corrected_image_source(self, url: str) -> str | None:
        if urlsplit is _PREVIEW_URLSPLIT:
            native = native_preview_urls.value(url, "corrected_image")
            if native is not None:
                return native[0]

        # This function adjusts any URLs from linx.li and
        # wikipedia.org to point to the actual image URL.  It's
        # structurally very similar to dropbox_media, and possibly
        # should be rewritten to use open graph, but has some value.
        parsed_url = urlsplit(url)
        if parsed_url.netloc.lower().endswith(".wikipedia.org") and parsed_url.path.startswith(
            "/wiki/File:"
        ):
            # Redirecting from "/wiki/File:" to "/wiki/Special:FilePath/File:"
            # A possible alternative, that avoids the redirect after hitting "Special:"
            # is using the first characters of md5($filename) to generate the URL
            newpath = parsed_url.path.replace("/wiki/File:", "/wiki/Special:FilePath/File:", 1)
            return parsed_url._replace(path=newpath).geturl()
        if parsed_url.netloc == "linx.li":
            return "https://linx.li/s" + parsed_url.path
        return None

    def dropbox_media(self, url: str) -> DropboxInlineMediaInfo | DropboxDeferredPreviewInfo | None:
        if not self.zmd.image_preview_enabled:
            return None
        native = (
            native_preview_urls.dropbox(url)
            if urlsplit is _PREVIEW_URLSPLIT
            and parse_qsl is _PREVIEW_PARSE_QSL
            and urlencode is _PREVIEW_URLENCODE
            else None
        )
        parsed_url = None
        if native is None:
            parsed_url = urlsplit(url)
            if parsed_url.netloc != "dropbox.com" and not parsed_url.netloc.endswith(
                ".dropbox.com"
            ):
                return None

            # Dropbox treats its legacy /sc/ links like shared folder links.
            path = parsed_url.path
            is_album = path.startswith(("/scl/fo/", "/sc/"))  # codespell:ignore fo
            if not is_album and not path.startswith("/scl/fi/"):
                return None
            media_url = None
        else:
            if native[0] is None:
                return None
            is_album, path, media_url = native[0]

        is_image = self.is_image(url)
        # mimetypes needs the path without query parameters.
        is_video = self.is_video(urlsplit(url).path if native is None else path)

        # Albums and other files use OpenGraph metadata from the embed worker.
        if is_album or not (is_image or is_video):
            return DropboxDeferredPreviewInfo(type="folder" if is_album else "file")

        if media_url is None:
            assert parsed_url is not None
            # raw=1 selects the actual media instead of the Dropbox preview.
            query_params = dict(parse_qsl(parsed_url.query))
            query_params["raw"] = "1"
            media_url = parsed_url._replace(query=urlencode(query_params)).geturl()
        return DropboxInlineMediaInfo(
            type="image" if is_image else "video",
            media_url=media_url,
        )

    def youtube_id(self, url: str) -> str | None:
        if not self.zmd.image_preview_enabled:
            return None

        if urlsplit is _PREVIEW_URLSPLIT and parse_qs is _PREVIEW_PARSE_QS:
            native = native_preview_urls.value(url, "youtube")
            if native is not None:
                return native[0]

        id = None
        split_url = urlsplit(url)
        if split_url.scheme in ("http", "https"):
            if split_url.hostname in (
                "m.youtube.com",
                "www.youtube.com",
                "www.youtube-nocookie.com",
                "youtube.com",
                "youtube-nocookie.com",
            ):
                query = parse_qs(split_url.query)
                if split_url.path in ("/watch", "/watch_popup") and "v" in query:
                    id = query["v"][0]
                elif split_url.path == "/watch_videos" and "video_ids" in query:
                    id = query["video_ids"][0].split(",", 1)[0]
                elif split_url.path.startswith(("/embed/", "/shorts/", "/v/")):
                    id = split_url.path.split("/", 3)[2]
            elif split_url.hostname == "youtu.be" and split_url.path.startswith("/"):
                id = split_url.path.removeprefix("/")

        if id is not None and re.fullmatch(r"[0-9A-Za-z_-]+", id):
            return id
        return None

    def youtube_title(self, extracted_data: UrlEmbedData) -> str | None:
        if extracted_data.title is not None:
            return f"YouTube - {extracted_data.title}"
        return None

    def youtube_image(self, url: str) -> str | None:
        yt_id = self.youtube_id(url)

        if yt_id is not None:
            return f"https://i.ytimg.com/vi/{yt_id}/mqdefault.jpg"
        return None

    def vimeo_id(self, url: str) -> str | None:
        if not self.zmd.image_preview_enabled:
            return None
        if re.match is _PREVIEW_RE_MATCH:
            native = native_preview_urls.value(url, "vimeo")
            if native is not None:
                return native[0]
        # (http|https)?:\/\/(www\.)?vimeo.com\/(?:channels\/(?:\w+\/)?|groups\/([^\/]*)\/videos\/|)(\d+)(?:|\/\?)
        # If it matches, match.group('id') is the video id.

        vimeo_re = (
            r"^((http|https)?:\/\/(www\.)?vimeo.com\/"
            r"(?:channels\/(?:\w+\/)?|groups\/"
            r"([^\/]*)\/videos\/|)(\d+)(?:|\/\?))$"
        )
        match = re.match(vimeo_re, url)
        if match is None:
            return None
        return match.group(5)

    def vimeo_title(self, extracted_data: UrlEmbedData) -> str | None:
        if extracted_data.title is not None:
            return f"Vimeo - {extracted_data.title}"
        return None

    def get_url_data(self, e: Element) -> tuple[str, str | None] | None:
        if e.tag == "a":
            url = e.get("href")
            assert url is not None
            return (url, e.text)
        return None

    def get_inlining_information(
        self,
        root: Element,
        found_url: ResultWithFamily[tuple[str, str | None]],
    ) -> LinkInfo:
        grandparent = found_url.family.grandparent
        parent = found_url.family.parent
        ahref_element = found_url.family.child
        (url, text) = found_url.result

        # url != text usually implies a named link, which we opt not to remove
        url_eq_text = text is None or url == text
        title = None if url_eq_text else text
        info: LinkInfo = {
            "parent": root,
            "title": title,
            "index": None,
            "remove": None,
        }

        if parent.tag == "li":
            info["parent"] = parent
            if not parent.text and not ahref_element.tail and url_eq_text:
                info["remove"] = ahref_element

        elif parent.tag == "p":
            assert grandparent is not None
            parent_index = None
            for index, uncle in enumerate(grandparent):
                if uncle is parent:
                    parent_index = index
                    break

            # Append to end of list of grandparent's children as normal
            info["parent"] = grandparent

            if (
                len(parent) == 1
                and (not parent.text or parent.text == "\n")
                and not ahref_element.tail
                and url_eq_text
            ):
                info["remove"] = parent

            if parent_index is not None:
                info["index"] = self.find_proper_insertion_index(grandparent, parent, parent_index)

        return info

    def handle_image_inlining(
        self,
        root: Element,
        found_url: ResultWithFamily[tuple[str, str | None]],
    ) -> None:
        info = self.get_inlining_information(root, found_url)
        (url, _text) = found_url.result
        actual_url = self.get_actual_image_url(url)
        self.add_a(
            info["parent"],
            image_url=actual_url,
            link=url,
            title=info["title"],
            insertion_index=info["index"],
        )
        if info["remove"] is not None:
            info["parent"].remove(info["remove"])

    def handle_youtube_url_inlining(
        self,
        root: Element,
        found_url: ResultWithFamily[tuple[str, str | None]],
        yt_image: str,
    ) -> None:
        info = self.get_inlining_information(root, found_url)
        (url, _text) = found_url.result
        yt_id = self.youtube_id(url)
        self.add_a(
            info["parent"],
            image_url=yt_image,
            link=url,
            class_attr="youtube-video message_inline_image",
            data_id=yt_id,
            insertion_index=info["index"],
            already_thumbnailed=True,
        )

    def find_proper_insertion_index(
        self, grandparent: Element, parent: Element, parent_index_in_grandparent: int
    ) -> int:
        # If there are several inline images from same paragraph, ensure that
        # they are in correct (and not opposite) order by inserting after last
        # inline image from paragraph 'parent'

        parent_links = [ele.attrib["href"] for ele in parent.iter(tag="a")]
        insertion_index = parent_index_in_grandparent

        while True:
            insertion_index += 1
            if insertion_index >= len(grandparent):
                return insertion_index

            uncle = grandparent[insertion_index]
            inline_image_classes = {
                "message_inline_image",
            }
            if (
                uncle.tag != "div"
                or "class" not in uncle.attrib
                or not (set(uncle.attrib["class"].split()) & inline_image_classes)
            ):
                return insertion_index

            uncle_link = uncle.find("a")
            assert uncle_link is not None
            if uncle_link.attrib["href"] not in parent_links:
                return insertion_index

    def is_video(self, url: str) -> bool:
        if not self.zmd.image_preview_enabled:
            return False

        url_type = guess_type(url)[0]
        # Video container formats broadly supported across browsers; see
        # https://developer.mozilla.org/en-US/docs/Web/Media/Formats/Containers#index_of_media_container_formats_file_types
        # Whether a specific file actually plays depends on the codecs
        # inside the container; the frontend hides the preview on a
        # playback error and falls back to the download link.
        supported_mimetypes = ["video/mp4", "video/quicktime", "video/webm"]
        return url_type in supported_mimetypes

    def add_video(
        self,
        root: Element,
        url: str,
        title: str | None,
        class_attr: str = "message_inline_image message_inline_video",
        insertion_index: int | None = None,
    ) -> None:
        if insertion_index is not None:
            div = Element("div")
            root.insert(insertion_index, div)
        else:
            div = SubElement(root, "div")

        div.set("class", class_attr)
        # Add `a` tag so that the syntax of video matches with
        # other media types and clients don't get confused.
        a = SubElement(div, "a")
        a.set("href", url)
        if title:
            a.set("title", title)
        video = SubElement(a, "video")
        video.set("src", url)
        video.set("preload", "metadata")

    def handle_video_inlining(
        self, root: Element, found_url: ResultWithFamily[tuple[str, str | None]]
    ) -> None:
        info = self.get_inlining_information(root, found_url)
        url = found_url.result[0]

        self.add_video(info["parent"], url, info["title"], insertion_index=info["index"])

        if info["remove"] is not None:
            info["parent"].remove(info["remove"])

    @override
    def run(self, root: Element) -> None:
        # Get all URLs from the blob
        found_urls = walk_tree_with_family(root, self.get_url_data)
        unique_urls = {found_url.result[0] for found_url in found_urls}
        # Collect unique URLs which are not quoted as we don't do
        # inline previews for links inside blockquotes.
        unique_previewable_urls = {
            found_url.result[0] for found_url in found_urls if not found_url.family.in_blockquote
        }

        # Update message.has_link attribute.
        if len(found_urls) > 0:
            self.zmd.zulip_rendering_result.has_link = True

        if self.zmd.zulip_message:
            for url in unique_urls:
                maybe_add_attachment_path_id(url, self.zmd)

        if len(found_urls) == 0:
            return

        if len(unique_previewable_urls) > self.INLINE_PREVIEW_LIMIT_PER_MESSAGE:
            return

        processed_urls: set[str] = set()

        for found_url in found_urls:
            (url, text) = found_url.result

            if url in unique_previewable_urls and url not in processed_urls:
                processed_urls.add(url)
            else:
                continue

            dropbox_media = self.dropbox_media(url)
            if isinstance(dropbox_media, DropboxDeferredPreviewInfo):
                # Media previewed via its OpenGraph image. Register the URL
                # until the embed_links worker supplies that image, then build
                # the embed from it.
                if self.zmd.url_embed_data is None or url not in self.zmd.url_embed_data:
                    self.zmd.zulip_rendering_result.links_for_preview.add(url)
                    continue

                # If there is data, but it's None, we did process the URL,
                # but it was not valid to preview. If no image was found,
                # `add_embed` below will skip building the embed.
                extracted_data = self.zmd.url_embed_data[url]
                if extracted_data is None:
                    continue

                if dropbox_media.type == "folder":
                    embed_title = "Dropbox folder"
                    embed_description = "Click to open folder."
                else:
                    embed_title = "Dropbox file"
                    embed_description = "Click to open file."

                self.add_embed(
                    root,
                    url,
                    UrlEmbedData(
                        type="image",
                        title=embed_title,
                        description=embed_description,
                        image=extracted_data.image,
                    ),
                )
                continue

            if isinstance(dropbox_media, DropboxInlineMediaInfo):
                found_url = ResultWithFamily(
                    family=found_url.family,
                    result=(dropbox_media.media_url, dropbox_media.media_url),
                )
                if dropbox_media.type == "image":
                    self.handle_image_inlining(root, found_url)
                else:
                    self.handle_video_inlining(root, found_url)
                continue

            # This needs to run after all the dropbox code has been run.
            # `is_video` will return True for dropbox video, and if this is
            # ran before the dropbox code, it will try to make the video
            # preview work without making the relevant changes to the dropbox
            # url.
            if self.is_video(url):
                self.handle_video_inlining(root, found_url)
                continue

            if self.is_image(url):
                image_source = self.corrected_image_source(url)
                if image_source is not None:
                    found_url = ResultWithFamily(
                        family=found_url.family,
                        result=(image_source, image_source),
                    )
                self.handle_image_inlining(root, found_url)
                continue

            netloc = urlsplit(url).netloc
            if netloc == "" or (
                self.zmd.zulip_realm is not None and netloc == self.zmd.zulip_realm.host
            ):
                # We don't have a strong use case for doing URL preview for relative links.
                continue

            youtube = self.youtube_image(url)
            if youtube is not None:
                self.handle_youtube_url_inlining(root, found_url, youtube)
                # NOTE: We don't `continue` here, to allow replacing the URL with
                # the title, if INLINE_URL_EMBED_PREVIEW feature is enabled.
                # The entire preview would ideally be shown only if the feature
                # is enabled, but URL previews are a beta feature and YouTube
                # previews are pretty stable.

            db_data: DbData | None = self.zmd.zulip_db_data
            if db_data and db_data.sent_by_bot:
                continue

            if not self.zmd.url_embed_preview_enabled:
                continue

            if self.zmd.url_embed_data is None or url not in self.zmd.url_embed_data:
                self.zmd.zulip_rendering_result.links_for_preview.add(url)
                continue

            # Existing but being None means that we did process the
            # URL, but it was not valid to preview.
            extracted_data = self.zmd.url_embed_data[url]
            if extracted_data is None:
                continue

            if youtube is not None:
                title = self.youtube_title(extracted_data)
                if title is not None:
                    if url == text:
                        found_url.family.child.text = title
                    else:
                        found_url.family.child.text = text
                continue
            self.add_embed(root, url, extracted_data)
            if self.vimeo_id(url):
                title = self.vimeo_title(extracted_data)
                if title:
                    if url == text:
                        found_url.family.child.text = title
                    else:
                        found_url.family.child.text = text


class CompiledInlineProcessor(markdown.inlinepatterns.InlineProcessor):
    def __init__(
        self, compiled_re: "Pattern[str] | re2._Regexp[str]", zmd: "ZulipMarkdown"
    ) -> None:
        # This is similar to the superclass's small __init__ function,
        # but we skip the compilation step and let the caller give us
        # a compiled regex.
        self.compiled_re = cast(
            Pattern[str], compiled_re
        )  # Python-Markdown doesn't expect re2, but it works well enough
        self.md = zmd
        self.zmd = zmd


class Timestamp(markdown.inlinepatterns.Pattern):
    @override
    def handleMatch(self, match: Match[str]) -> Element | str:
        time_input_string = match.group("time")
        try:
            timestamp = datetime.fromisoformat(time_input_string)
        except ValueError:
            return f"&lt;time:{time_input_string}&gt;"

        # Use HTML5 <time> element for valid timestamps.
        time_element = Element("time")
        if timestamp.tzinfo:
            try:
                timestamp = timestamp.astimezone(timezone.utc)
            except (ValueError, OverflowError):
                return f"&lt;time:{time_input_string}&gt;"
        else:
            timestamp = timestamp.replace(tzinfo=timezone.utc)
        time_element.set("datetime", timestamp.isoformat().replace("+00:00", "Z"))
        # Set text to initial input, so simple clients translating
        # HTML to text will at least display something.
        time_element.text = markdown.util.AtomicString(time_input_string)
        return time_element


# From https://unicode.org/reports/tr51/#EBNF_and_Regex. Keep this synced with `possible_emoji_regex`.
POSSIBLE_EMOJI_RE = regex.compile(
    r"""(?P<syntax>
\p{RI} \p{RI}
| \p{Emoji}
  (?: \p{Emoji_Modifier}
  | \uFE0F \u20E3?
  | [\U000E0020-\U000E007E]+ \U000E007F
  )?
  (?: \u200D
    (?: \p{RI} \p{RI}
    | \p{Emoji}
      (?: \p{Emoji_Modifier}
      | \uFE0F \u20E3?
      | [\U000E0020-\U000E007E]+ \U000E007F
      )?
    )
  )*)
""",
    regex.VERBOSE,
)


def make_emoji(codepoint: str, display_string: str) -> Element:
    # Replace underscore in emoji's title with space
    title = display_string[1:-1].replace("_", " ")
    span = Element("span")
    span.set("class", f"emoji emoji-{codepoint}")
    span.set("title", title)
    span.set("role", "img")
    span.set("aria-label", title)
    span.text = markdown.util.AtomicString(display_string)
    return span


def make_realm_emoji(src: str, display_string: str) -> Element:
    elt = Element("img")
    elt.set("src", src)
    elt.set("class", "emoji")
    elt.set("alt", display_string)
    elt.set("title", display_string[1:-1].replace("_", " "))
    return elt


class EmoticonTranslation(markdown.inlinepatterns.Pattern):
    """Translates emoticons like `:)` into emoji like `:smile:`."""

    def __init__(self, pattern: str, zmd: "ZulipMarkdown") -> None:
        super().__init__(pattern, zmd)
        self.zmd = zmd

    @override
    def handleMatch(self, match: Match[str]) -> Element | None:
        db_data: DbData | None = self.zmd.zulip_db_data
        if db_data is None or not db_data.translate_emoticons:
            return None

        emoticon = match.group("emoticon")
        translated = translate_emoticons(emoticon)
        name = translated[1:-1]
        return make_emoji(name_to_codepoint[name], translated)


TEXT_PRESENTATION_RE = regex.compile(r"\P{Emoji_Presentation}\u20E3?")


class UnicodeEmoji(CompiledInlineProcessor):
    @override
    def handleMatch(  # type: ignore[override] # https://github.com/python/mypy/issues/10197
        self, match: Match[str], data: str
    ) -> tuple[Element | str | None, int | None, int | None]:
        orig_syntax = match.group("syntax")

        # We want to avoid turning things like arrows (↔) and keycaps (numbers
        # in boxes) into qualified emoji.
        # More specifically, we skip anything with text in the second column of
        # this table https://unicode.org/Public/emoji/1.0/emoji-data.txt
        if TEXT_PRESENTATION_RE.fullmatch(orig_syntax):
            return None, None, None

        codepoint = emoji_to_hex_codepoint(unqualify_emoji(orig_syntax))
        if codepoint in codepoint_to_name:
            display_string = ":" + codepoint_to_name[codepoint] + ":"
            return make_emoji(codepoint, display_string), match.start(), match.end()
        else:
            return None, None, None


class Emoji(markdown.inlinepatterns.Pattern):
    def __init__(self, pattern: str, zmd: "ZulipMarkdown") -> None:
        super().__init__(pattern, zmd)
        self.zmd = zmd

    @override
    def handleMatch(self, match: Match[str]) -> str | Element | None:
        orig_syntax = match.group("syntax")
        name = orig_syntax[1:-1]

        active_realm_emoji: dict[str, EmojiInfo] = {}
        db_data: DbData | None = self.zmd.zulip_db_data
        if db_data is not None:
            active_realm_emoji = db_data.active_realm_emoji

        if name in active_realm_emoji:
            return make_realm_emoji(active_realm_emoji[name]["source_url"], orig_syntax)
        elif name == "zulip":
            # We explicitly do not use staticfiles to generate the URL
            # for this, so that it is portable if exported.
            return make_realm_emoji(
                "/static/generated/emoji/images/emoji/unicode/zulip.png", orig_syntax
            )
        elif name in name_to_codepoint:
            return make_emoji(name_to_codepoint[name], orig_syntax)
        else:
            return orig_syntax


def content_has_emoji_syntax(content: str) -> bool:
    return re.search(EMOJI_REGEX, content) is not None


class Tex(markdown.inlinepatterns.Pattern):
    @override
    def handleMatch(self, match: Match[str]) -> str | Element:
        handler = getattr(_rust_tex_handlers, "render_markdown_inline_tex", None)
        if handler is not None:
            return cast(str | Element, handler(self, match, globals()))
        rendered = render_tex(match.group("body"), is_inline=True)
        if rendered is not None:
            return self.md.htmlStash.store(rendered)
        else:  # Something went wrong while rendering
            span = Element("span")
            span.set("class", "tex-error")
            span.text = markdown.util.AtomicString("$$" + match.group("body") + "$$")
            return span


def sanitize_url(url: str) -> str | None:
    """
    Sanitize a URL against XSS attacks.
    See the docstring on markdown.inlinepatterns.LinkPattern.sanitize_url.
    """
    try:
        parts = urlsplit(url.replace(" ", "%20"))
        scheme, netloc, path, query, fragment = parts
    except ValueError:
        # Bad URL - so bad it couldn't be parsed.
        return ""

    # If there is no scheme or netloc and there is a '@' in the path,
    # treat it as a mailto: and set the appropriate scheme
    if scheme == "" and netloc == "" and "@" in path:
        scheme = "mailto"
    elif scheme == "" and netloc == "" and len(path) > 0 and path[0] == "/":
        # Allow domain-relative links
        relative_url = urlunsplit(("", "", path, query, fragment))
        # Browsers read a URL starting with "//" as a link to another
        # host, and read "\" as "/" there. urlunsplit may return such a
        # URL here (e.g., for "////example.com").
        if relative_url.startswith(("//", "/\\")):
            return None
        return relative_url
    elif (scheme, netloc, path, query) == ("", "", "", "") and len(fragment) > 0:
        # Allow fragment links
        return urlunsplit(("", "", "", "", fragment))

    # Zulip modification: If scheme is not specified, assume http://
    # We re-enter sanitize_url because netloc etc. need to be re-parsed.
    if not scheme:
        return sanitize_url("http://" + url)

    # Upstream code will accept a URL like javascript://foo because it
    # appears to have a netloc.  Additionally there are plenty of other
    # schemes that do weird things like launch external programs.  To be
    # on the safe side, we allow a fixed set of schemes.
    if scheme not in allowed_schemes:
        return None

    # The "file" scheme is only allowed when ENABLE_FILE_LINKS is set;
    # otherwise, explicit Markdown links like [text](file:///etc/passwd)
    # would bypass the restriction that already applies to bare
    # file:// URLs via the autolinker (see file_links above).
    if scheme == "file" and not settings.ENABLE_FILE_LINKS:
        return None

    # Upstream code scans path, parameters, and query for colon characters
    # because
    #
    #    some aliases [for javascript:] will appear to urllib.parse to have
    #    no scheme. On top of that relative links (i.e.: "foo/bar.html")
    #    have no scheme.
    #
    # We already converted an empty scheme to http:// above, so we skip
    # the colon check, which would also forbid a lot of legitimate URLs.

    # URL passes all tests. Return URL as-is.
    return urlunsplit((scheme, netloc, path, query, fragment))


def url_to_a(db_data: DbData | None, url: str, text: str | None = None) -> Element | str:
    a = Element("a")

    href = sanitize_url(url)
    if href is None:
        # Rejected by sanitize_url; render it as plain text.
        return url
    if text is None:
        text = markdown.util.AtomicString(url)

    href = rewrite_local_links_to_relative(db_data, href)

    a.set("href", href)
    a.text = text
    return a


class CompiledPattern(markdown.inlinepatterns.Pattern):
    def __init__(self, compiled_re: Pattern[str], zmd: "ZulipMarkdown") -> None:
        # This is similar to the superclass's small __init__ function,
        # but we skip the compilation step and let the caller give us
        # a compiled regex.
        self.compiled_re = compiled_re
        self.md = zmd
        self.zmd = zmd


class AutoLink(CompiledPattern):
    @override
    def handleMatch(self, match: Match[str]) -> ElementStringNone:
        url = match.group("url")
        db_data: DbData | None = self.zmd.zulip_db_data
        return url_to_a(db_data, url)


_STOCK_OLIST_START = re.compile(r"^[ ]{0,1}\d+\.[ ]+(.*)")
_STOCK_ULIST_START = re.compile(r"^[ ]{0,1}[*+-][ ]+(.*)")


def _is_standard_list_start_pattern(pattern: object, expected: re.Pattern[str]) -> bool:
    return type(pattern) is re.Pattern and pattern == expected


class OListProcessor(sane_lists.SaneOListProcessor):
    def __init__(self, parser: BlockParser) -> None:
        parser.md.tab_length = 2
        super().__init__(parser)
        parser.md.tab_length = 4

    @override
    def run(self, parent: Element, blocks: list[str]) -> None:
        if (
            type(self) is OListProcessor
            and _rust_markdown_list_blocks is None
            and getattr(self.get_items, "__func__", None) is _STANDARD_OLIST_ITEMS
            and getattr(self.lastChild, "__func__", None) is _STANDARD_LAYOUT_LAST_CHILD
            and run_list_layout(self, parent, blocks)
        ):
            return
        super().run(parent, blocks)

    @override
    def test(self, parent: Element, block: str) -> bool:
        if _rust_markdown_list_blocks is not None:
            result = _rust_markdown_list_blocks.starts_markdown_list(block, True)
            if result is not None:
                return result
        elif (
            _starts_prepared_markdown_list is not None
            and type(self) is OListProcessor
            and type(block) is str
            and _is_standard_list_start_pattern(self.RE, _STOCK_OLIST_START)
        ):
            result = _starts_prepared_markdown_list(block, True)
            if result is not None:
                return result
        return super().test(parent, block)

    @override
    def get_items(self, block: str) -> list[str]:
        if _rust_markdown_list_blocks is not None:
            result = _rust_markdown_list_blocks.split_markdown_list_items(block, True)
            if result is not None:
                items, start = result
                assert start is not None
                self.STARTSWITH = start  # type: ignore[misc] # Upstream mutates this ClassVar-stubbed attribute.
                return items
        return super().get_items(block)


class UListProcessor(sane_lists.SaneUListProcessor):
    """Unordered lists, but with 2-space indent"""

    def __init__(self, parser: BlockParser) -> None:
        parser.md.tab_length = 2
        super().__init__(parser)
        parser.md.tab_length = 4

    @override
    def run(self, parent: Element, blocks: list[str]) -> None:
        if (
            type(self) is UListProcessor
            and _rust_markdown_list_blocks is None
            and getattr(self.get_items, "__func__", None) is _STANDARD_ULIST_ITEMS
            and getattr(self.lastChild, "__func__", None) is _STANDARD_LAYOUT_LAST_CHILD
            and run_list_layout(self, parent, blocks)
        ):
            return
        super().run(parent, blocks)

    @override
    def test(self, parent: Element, block: str) -> bool:
        if _rust_markdown_list_blocks is not None:
            result = _rust_markdown_list_blocks.starts_markdown_list(block, False)
            if result is not None:
                return result
        elif (
            _starts_prepared_markdown_list is not None
            and type(self) is UListProcessor
            and type(block) is str
            and _is_standard_list_start_pattern(self.RE, _STOCK_ULIST_START)
        ):
            result = _starts_prepared_markdown_list(block, False)
            if result is not None:
                return result
        return super().test(parent, block)

    @override
    def get_items(self, block: str) -> list[str]:
        if _rust_markdown_list_blocks is not None:
            result = _rust_markdown_list_blocks.split_markdown_list_items(block, False)
            if result is not None:
                return result[0]
        return super().get_items(block)


_STANDARD_OLIST_ITEMS = OListProcessor.get_items
_STANDARD_ULIST_ITEMS = UListProcessor.get_items
_STANDARD_LAYOUT_LAST_CHILD = markdown.blockprocessors.OListProcessor.lastChild


_STOCK_LIST_INDENT_RE = re.compile(r"^(([ ]{2})+)")


def _stock_list_tags(tags: object, expected: list[str]) -> bool:
    return type(tags) is list and all(type(tag) is str for tag in tags) and tags == expected


class ListIndentProcessor(markdown.blockprocessors.ListIndentProcessor):
    """Process unordered list blocks.

    Based on markdown.blockprocessors.ListIndentProcessor, but with 2-space indent
    """

    def __init__(self, parser: BlockParser) -> None:
        # HACK: Set the tab length to 2 just for the initialization of
        # this class, so that bulleted lists (and only bulleted lists)
        # work off 2-space indentation.
        parser.md.tab_length = 2
        super().__init__(parser)
        parser.md.tab_length = 4

    @override
    def run(self, parent: Element, blocks: list[str]) -> None:
        if (
            type(self) is ListIndentProcessor
            and _rust_markdown_list_indent is None
            and getattr(self.get_level, "__func__", None) is _STANDARD_LIST_GET_LEVEL
            and getattr(self.looseDetab, "__func__", None) is _STANDARD_LIST_LOOSE_DETAB
            and getattr(self.lastChild, "__func__", None) is _STANDARD_LIST_LAST_CHILD
            and run_list_indent_layout(self, parent, blocks)
        ):
            return
        super().run(parent, blocks)

    @override
    def get_level(self, parent: Element, block: str) -> tuple[int, Element]:
        if _rust_markdown_list_indent is not None:
            descendants = [parent]
            while len(descendants[-1]):
                descendants.append(descendants[-1][-1])
            result = _rust_markdown_list_indent.markdown_list_indent_parent(
                block, self.parser.state.isstate("list"), [child.tag for child in descendants[1:]]
            )
            if result is not None:
                level, steps = result
                return level, descendants[steps]
        elif (
            _select_prepared_markdown_list_parent is not None
            and type(self) is ListIndentProcessor
            and type(parent) is Element
            and type(block) is str
            and type(self.tab_length) is int
            and self.tab_length == 2
            and type(self.parser.state) is markdown.blockparser.State
            and getattr(self.lastChild, "__func__", None) is _STANDARD_LIST_LAST_CHILD
            and _is_standard_list_start_pattern(self.INDENT_RE, _STOCK_LIST_INDENT_RE)
            and _stock_list_tags(self.ITEM_TYPES, ["li"])
            and _stock_list_tags(self.LIST_TYPES, ["ul", "ol"])
        ):
            result = _select_prepared_markdown_list_parent(
                block, bool(self.parser.state.isstate("list")), parent, Element
            )
            if result is not None:
                return cast(tuple[int, Element], result)
        return super().get_level(parent, block)

    @override
    def looseDetab(self, text: str, level: int = 1) -> str:
        if _rust_markdown_list_indent is not None:
            result = _rust_markdown_list_indent.detab_markdown_list(text, level)
            if result is not None:
                return result
        elif (
            _detab_prepared_markdown_list is not None
            and type(self) is ListIndentProcessor
            and type(text) is str
            and type(level) is int
            and type(self.tab_length) is int
            and self.tab_length == 2
        ):
            result = _detab_prepared_markdown_list(text, level)
            if result is not None:
                return result
        return super().looseDetab(text, level)


_STANDARD_LIST_GET_LEVEL = ListIndentProcessor.get_level
_STANDARD_LIST_LOOSE_DETAB = ListIndentProcessor.looseDetab
_STANDARD_LIST_LAST_CHILD = ListIndentProcessor.lastChild


_STANDARD_HEADING_RE = re.compile(
    r"(?:^|\n)(?P<level>#{1,6})\s(?P<header>(?:\\.|[^\\])*?)#*(?:\n|$)"
)


class HashHeaderProcessor(markdown.blockprocessors.HashHeaderProcessor):
    """Process hash headers.

    Based on markdown.blockprocessors.HashHeaderProcessor, but requires space for heading.
    """

    # Original regex for hashheader is
    # RE = re.compile(r'(?:^|\n)(?P<level>#{1,6})(?P<header>(?:\\.|[^\\])*?)#*(?:\n|$)')
    RE = _STANDARD_HEADING_RE

    @override
    def test(self, parent: Element, block: str) -> bool:
        if (
            _rust_markdown_headings is not None
            and self.RE is _STANDARD_HEADING_RE
            and type(block) is str
        ):
            result = _rust_markdown_headings.parse_markdown_heading(block)
            if result is not None:
                return result[0] is not None
        return super().test(parent, block)

    @override
    def run(self, parent: Element, blocks: list[str]) -> None:
        if (
            _rust_markdown_headings is not None
            and self.RE is _STANDARD_HEADING_RE
            and type(blocks) is list
            and blocks
            and type(blocks[0]) is str
        ):
            result = _rust_markdown_headings.parse_markdown_heading(blocks[0])
            if result is not None and result[0] is not None:
                level, text, before, after = result
                blocks.pop(0)
                if before:
                    self.parser.parseBlocks(parent, [before])
                heading = SubElement(parent, f"h{level}")
                heading.text = text
                if after:
                    if self.parser.state.isstate("looselist"):
                        after = self.looseDetab(after)
                    blocks.insert(0, after)
                return
        super().run(parent, blocks)


_STANDARD_HR_SEARCH_RE = markdown.blockprocessors.HRProcessor.SEARCH_RE


class HRProcessor(markdown.blockprocessors.HRProcessor):
    @override
    def test(self, parent: Element, block: str) -> bool:
        if (
            _rust_markdown_horizontal_rules is not None
            and type(self) is HRProcessor
            and self.SEARCH_RE is _STANDARD_HR_SEARCH_RE
            and type(block) is str
        ):
            result = _rust_markdown_horizontal_rules.parse_markdown_horizontal_rule(block)
            if result is not None:
                return result[0]
        return super().test(parent, block)

    @override
    def run(self, parent: Element, blocks: list[str]) -> None:
        if (
            _rust_markdown_horizontal_rules is not None
            and type(self) is HRProcessor
            and self.SEARCH_RE is _STANDARD_HR_SEARCH_RE
            and type(blocks) is list
            and blocks
            and type(blocks[0]) is str
        ):
            result = _rust_markdown_horizontal_rules.parse_markdown_horizontal_rule(blocks[0])
            if result is not None and result[0]:
                _, before, after = result
                blocks.pop(0)
                if before:
                    self.parser.parseBlocks(parent, [before])
                SubElement(parent, "hr")
                if after:
                    blocks.insert(0, after)
                return
        super().run(parent, blocks)


_STANDARD_PARAGRAPH_LAST_CHILD = markdown.blockprocessors.ParagraphProcessor.lastChild


class ParagraphProcessor(markdown.blockprocessors.ParagraphProcessor):
    @override
    def run(self, parent: Element, blocks: list[str]) -> None:
        if (
            _rust_markdown_paragraphs is not None
            and type(self) is ParagraphProcessor
            and type(parent) is Element
            and type(blocks) is list
            and blocks
            and type(blocks[0]) is str
            and type(self.parser.state) is markdown.blockparser.State
            and getattr(self.lastChild, "__func__", None) is _STANDARD_PARAGRAPH_LAST_CHILD
        ):
            tight_list = self.parser.state.isstate("list")
            sibling = self.lastChild(parent) if tight_list else None
            previous_text = sibling.tail if sibling is not None else parent.text
            result = (
                _rust_markdown_paragraphs.plan_markdown_paragraph(
                    blocks[0], tight_list, sibling is not None, previous_text
                )
                if previous_text is None or type(previous_text) is str
                else None
            )
            if result is not None:
                kind, text = result
                blocks.pop(0)
                if kind == "paragraph":
                    SubElement(parent, "p").text = text
                elif kind == "tail":
                    assert sibling is not None
                    sibling.tail = text
                elif kind == "parent":
                    parent.text = text
                return
        super().run(parent, blocks)


_STANDARD_BLOCKQUOTE_RE = re.compile(
    r"(^|\n)(?!(?:[ ]{0,3}>\s*(?:$|\n))*(?:$|\n))[ ]{0,3}>[ ]?(.*)"
)


def _silence_blockquote_mentions(line: str, *, standard: bool) -> str:
    if _rust_markdown_quote_mentions is not None:
        result = _rust_markdown_quote_mentions.silence_quoted_markdown_mentions(line)
        if result is not None:
            return result
    elif (
        standard
        and type(line) is str
        and mention.MENTIONS_RE is mention._reference_user_mention_regex
        and mention.USER_GROUP_MENTIONS_RE is mention._reference_group_mention_regex
    ):
        silence = getattr(
            _rust_prepared_quote_mentions, "silence_prepared_markdown_quote_mentions", None
        )
        if silence is not None:
            result = silence(line)
            if result is not None:
                return result
    line = mention.MENTIONS_RE.sub(lambda m: "@_**{}**".format(m.group("match")), line)
    return mention.USER_GROUP_MENTIONS_RE.sub(lambda m: "@_*{}*".format(m.group("match")), line)


class BlockQuoteProcessor(markdown.blockprocessors.BlockQuoteProcessor):
    """Process block quotes.

    Based on markdown.blockprocessors.BlockQuoteProcessor, but with 2-space indent
    """

    # Original regex for blockquote is RE = re.compile(r'(^|\n)[ ]{0,3}>[ ]?(.*)')
    RE = _STANDARD_BLOCKQUOTE_RE

    @override
    def test(self, parent: Element, block: str) -> bool:
        if (
            _rust_markdown_blockquotes is not None
            and type(self) is BlockQuoteProcessor
            and self.RE is _STANDARD_BLOCKQUOTE_RE
            and type(block) is str
        ):
            result = _rust_markdown_blockquotes.split_markdown_blockquote(block)
            if result is not None:
                return result[0] and not markdown.util.nearing_recursion_limit()
        return bool(self.RE.search(block)) and not markdown.util.nearing_recursion_limit()

    # run() is very slightly forked from the base class; see notes below.
    @override
    def run(self, parent: Element, blocks: list[str]) -> None:
        block = blocks.pop(0)
        result = (
            _rust_markdown_blockquotes.split_markdown_blockquote(block)
            if (
                _rust_markdown_blockquotes is not None
                and type(self) is BlockQuoteProcessor
                and self.RE is _STANDARD_BLOCKQUOTE_RE
                and type(block) is str
            )
            else None
        )
        if result is not None:
            matched, before, quote_block = result
        else:
            m = self.RE.search(block)
            matched = m is not None
            before = block[: m.start()] if m else ""
            quote_block = block[m.start() :] if m else block
        if matched:
            # Pass lines before blockquote in recursively for parsing first.
            self.parser.parseBlocks(parent, [before])
            # Remove ``> `` from beginning of each line.
            block = "\n".join([self.clean(line) for line in quote_block.split("\n")])

        # Zulip modification: The next line is patched to match
        # CommonMark rather than original Markdown.  In original
        # Markdown, blockquotes with a blank line between them were
        # merged, which makes it impossible to break a blockquote with
        # a blank line intentionally.
        #
        # This is a new blockquote. Create a new parent element.
        quote = SubElement(parent, "blockquote")

        # Recursively parse block with blockquote as parent.
        # change parser state so blockquotes embedded in lists use p tags
        self.parser.state.set("blockquote")
        self.parser.parseChunk(quote, block)
        self.parser.state.reset()

    @override
    def clean(self, line: str) -> str:
        line = _silence_blockquote_mentions(line, standard=type(self) is BlockQuoteProcessor)
        if (
            _rust_markdown_blockquotes is not None
            and type(self) is BlockQuoteProcessor
            and self.RE is _STANDARD_BLOCKQUOTE_RE
            and type(line) is str
        ):
            result = _rust_markdown_blockquotes.strip_markdown_blockquote_marker(line)
            if result is not None:
                return result
        return super().clean(line)


@dataclass
class Fence:
    fence_str: str
    is_code: bool


_STANDARD_LIST_ITEM_RE = re.compile(r"^[ ]*([*+-]|\d\.)[ ]+(.*)", re.MULTILINE)
_STANDARD_LIST_FENCE_PARSER = parse_fence_line
_STANDARD_LIST_FENCE_RE = fenced_code.FENCE_RE


class MarkdownListPreprocessor(markdown.preprocessors.Preprocessor):
    """Allows list blocks that come directly after another block
    to be rendered as a list.

    Detects paragraphs that have a matching list item that comes
    directly after a line of text, and inserts a newline between
    to satisfy Markdown"""

    LI_RE = _STANDARD_LIST_ITEM_RE

    @override
    def run(self, lines: list[str]) -> list[str]:
        """Insert a newline between a paragraph and ulist if missing"""
        if (
            _rust_markdown_lists is not None
            and type(self) is MarkdownListPreprocessor
            and self.LI_RE is _STANDARD_LIST_ITEM_RE
            and parse_fence_line is _STANDARD_LIST_FENCE_PARSER
            and fenced_code.FENCE_RE is _STANDARD_LIST_FENCE_RE
            and type(lines) is list
            and all(type(line) is str for line in lines)
        ):
            positions = _rust_markdown_lists.markdown_list_separator_positions(lines)
            if positions is not None:
                output = []
                start = 0
                for position in positions:
                    output.extend(lines[start:position])
                    output.append("")
                    start = position
                output.extend(lines[start:])
                return output

        inserts = 0
        in_code_fence: bool = False
        open_fences: list[Fence] = []
        copy = lines[:]
        for i in range(len(lines) - 1):
            # Ignore anything that is inside a fenced code block but not quoted.
            # We ignore all lines where some parent is a non-quote code block.
            parsed_fence = parse_fence_line(lines[i])
            if parsed_fence is not None:
                fence_str, lang, _header = parsed_fence
                is_code = lang not in ("quote", "quoted")
                matches_last_fence = (
                    fence_str == open_fences[-1].fence_str if open_fences else False
                )
                closes_last_fence = not lang and matches_last_fence

                if closes_last_fence:
                    open_fences.pop()
                else:
                    open_fences.append(Fence(fence_str, is_code))

                in_code_fence = any(fence.is_code for fence in open_fences)

            # If we're not in a fenced block and we detect an upcoming list
            # hanging off any block (including a list of another type), add
            # a newline.
            li1 = self.LI_RE.match(lines[i])
            li2 = self.LI_RE.match(lines[i + 1])
            if (
                not in_code_fence
                and lines[i]
                and (
                    (li2 and not li1)
                    or (li1 and li2 and (len(li1.group(1)) == 1) != (len(li2.group(1)) == 1))
                )
            ):
                copy.insert(i + inserts + 1, "")
                inserts += 1
        return copy


# Name for the outer capture group we use to separate whitespace and
# other delimiters from the actual content.  This value won't be an
# option in user-entered capture groups.
BEFORE_CAPTURE_GROUP = "linkifier_before_match"
OUTER_CAPTURE_GROUP = "linkifier_actual_match"
AFTER_CAPTURE_GROUP = "linkifier_after_match"


def prepare_linkifier_pattern(source: str) -> str:
    """Augment a linkifier so it only matches after start-of-string,
    whitespace, or opening delimiters, won't match if there are word
    characters directly after, and saves what was matched as
    OUTER_CAPTURE_GROUP."""

    # This NEL character (0x85) is interpolated via a variable,
    # because r"" strings cannot use backslash escapes.
    next_line = "\u0085"

    # We use an extended definition of 'whitespace' which is
    # equivalent to \p{White_Space} -- since \s in re2 only matches
    # ASCII spaces, and re2 does not support \p{White_Space}.
    #
    # This implementation should be kept in sync with the one in
    # web/src/linkifiers.ts.
    return rf"""(?P<{BEFORE_CAPTURE_GROUP}>^|\s|{next_line}|\pZ|['"(,:<])(?P<{OUTER_CAPTURE_GROUP}>{source})(?P<{AFTER_CAPTURE_GROUP}>$|[^\pL\pN])"""


# We use maxsize of 10000. We need to prevent against admins
# accidentally churning their linkifier configurations, so
# we have to impose a reasonable max.  Having said that,
# we want a pretty aggressive cache, since markdown
# rendering is a critical performance path with regard to
# latency.
@lru_cache(maxsize=10000)
def get_compiled_linkifier_regex(source_pattern: str) -> "re2._Regexp[str]":
    # Do not write errors to stderr (this still raises exceptions)
    options = re2.Options()
    options.log_errors = False
    return re2.compile(prepare_linkifier_pattern(source_pattern), options=options)


# Given a regular expression pattern, linkifies groups that match it
# using the provided format string to construct the URL.
class LinkifierPattern(CompiledInlineProcessor):
    """Applied a given linkifier to the input"""

    def __init__(
        self,
        source_pattern: str,
        url_template: str,
        zmd: "ZulipMarkdown",
    ) -> None:
        compiled_re2 = get_compiled_linkifier_regex(source_pattern)
        self.prepared_url_template = uri_template.URITemplate(url_template)
        super().__init__(compiled_re2, zmd)

    @override
    def handleMatch(  # type: ignore[override] # https://github.com/python/mypy/issues/10197
        self, m: Match[str], data: str
    ) -> tuple[Element | str | None, int | None, int | None]:
        db_data: DbData | None = self.zmd.zulip_db_data
        url = url_to_a(
            db_data,
            self.prepared_url_template.expand(**m.groupdict()),
            markdown.util.AtomicString(m.group(OUTER_CAPTURE_GROUP)),
        )
        if isinstance(url, str):
            return None, None, None

        return (
            url,
            m.start(2),
            m.end(2),
        )


MentionSpanFields: TypeAlias = tuple[
    list[tuple[str, str]] | None,
    str | None,
    Literal["user", "group", "stream", "topic"] | None,
    int | None,
]


def build_mention_span(zmd: "ZulipMarkdown", fields: MentionSpanFields) -> Element | None:
    attributes, text, notification, id = fields
    if attributes is None:
        return None
    assert text is not None
    if notification == "user":
        assert id is not None
        zmd.zulip_rendering_result.mentions_user_ids.add(id)
    elif notification == "group":
        assert id is not None
        zmd.zulip_rendering_result.mentions_user_group_ids.add(id)
    elif notification == "stream":
        zmd.zulip_rendering_result.mentions_stream_wildcard = True
    elif notification == "topic":
        zmd.zulip_rendering_result.mentions_topic_wildcard = True
    el = Element("span", dict(attributes))
    el.text = markdown.util.AtomicString(text)
    return el


_reference_mention_span_builder = build_mention_span


def _is_exact_mention_bool(value: object) -> bool:
    # Keep non-bool compatibility values out of PyO3's typed arguments.
    return type(value) is bool


class UserMentionPattern(CompiledInlineProcessor):
    @override
    def handleMatch(  # type: ignore[override] # https://github.com/python/mypy/issues/10197
        self, m: Match[str], data: str
    ) -> tuple[Element | str | None, int | None, int | None]:
        name = m.group("match")
        silent = m.group("silent") == "_"
        db_data: DbData | None = self.zmd.zulip_db_data
        if db_data is not None:
            topic_wildcard = mention.user_mention_matches_topic_wildcard(name)
            stream_wildcard = mention.user_mention_matches_stream_wildcard(name)

            # For @**|id** and @**name|id** mention syntaxes.
            id_syntax_match = re.match(r"(?P<full_name>.+)?\|(?P<user_id>\d+)$", name)
            if id_syntax_match:
                full_name = id_syntax_match.group("full_name")
                id = int(id_syntax_match.group("user_id"))
                user = db_data.mention_data.get_user_by_id(id)

                # For @**name|id**, we need to specifically check that
                # name matches the full_name of user in mention_data.
                # This enforces our decision that
                # @**user_1_name|id_for_user_2** should be invalid syntax.
                if full_name and user and user.full_name != full_name:
                    return None, None, None
            else:
                # For @**name** syntax.
                user = db_data.mention_data.get_user_by_name(name)

            fields = None
            if _rust_markdown_inline_mentions is not None:
                fields = _rust_markdown_inline_mentions.user_markdown_mention_fields(
                    name,
                    silent,
                    None if user is None else (user.id, user.full_name, user.is_active),
                )
            elif (
                _rust_prepared_user_mention_fields is not None
                and build_mention_span is _reference_mention_span_builder
                and type(name) is str
                and type(silent) is bool
                and _is_exact_mention_bool(stream_wildcard)
                and _is_exact_mention_bool(topic_wildcard)
                and (
                    user is None
                    or (
                        type(user) is FullNameInfo
                        and type(user.id) is int
                        and -(2**31) <= user.id < 2**31
                        and type(user.full_name) is str
                        and type(user.is_active) is bool
                    )
                )
            ):
                # Django has already classified wildcards and resolved the user.
                fields = _rust_prepared_user_mention_fields.prepared_user_mention_fields(
                    name,
                    silent,
                    stream_wildcard,
                    topic_wildcard,
                    None if user is None else (user.id, user.full_name, user.is_active),
                )
            if fields is not None:
                el = build_mention_span(self.zmd, fields)
                if el is None:
                    return None, None, None
                return el, m.start(), m.end()

            user_id = None
            if stream_wildcard:
                if not silent:
                    self.zmd.zulip_rendering_result.mentions_stream_wildcard = True
                user_id = "*"
            elif topic_wildcard:
                if not silent:
                    self.zmd.zulip_rendering_result.mentions_topic_wildcard = True
            elif user is not None:
                assert isinstance(user, FullNameInfo)
                if not user.is_active:
                    silent = True

                if not silent:
                    self.zmd.zulip_rendering_result.mentions_user_ids.add(user.id)
                name = user.full_name
                user_id = str(user.id)
            else:
                # Don't highlight @mentions that don't refer to a valid user
                return None, None, None

            el = Element("span")
            if user_id:
                el.set("data-user-id", user_id)
            text = f"@{name}"
            if topic_wildcard:
                el.set("class", "topic-mention")
            elif stream_wildcard:
                el.set("class", "user-mention channel-wildcard-mention")
            else:
                el.set("class", "user-mention")
            if silent:
                el.set("class", el.get("class", "") + " silent")
                text = f"{name}"
            el.text = markdown.util.AtomicString(text)
            return el, m.start(), m.end()
        return None, None, None


_reference_group_mention_display_name = get_user_group_mention_display_name
_reference_system_group_mention_labels = SystemGroups.GROUP_DISPLAY_NAME_MAP.copy()


class UserGroupMentionPattern(CompiledInlineProcessor):
    @override
    def handleMatch(  # type: ignore[override] # https://github.com/python/mypy/issues/10197
        self, m: Match[str], data: str
    ) -> tuple[Element | str | None, int | None, int | None]:
        name = m.group("match")
        silent = m.group("silent") == "_"
        db_data: DbData | None = self.zmd.zulip_db_data

        if db_data is not None:
            user_group = db_data.mention_data.get_user_group(name)
            if user_group:
                fields = None
                prepared_label = None
                if _rust_markdown_inline_mentions is not None:
                    fields = _rust_markdown_inline_mentions.group_markdown_mention_fields(
                        user_group.id,
                        str(get_user_group_mention_display_name(user_group)),
                        silent,
                        user_group.deactivated,
                    )
                elif (
                    _rust_prepared_group_mention_fields is not None
                    and build_mention_span is _reference_mention_span_builder
                    and get_user_group_mention_display_name is _reference_group_mention_display_name
                    and type(user_group) is NamedUserGroup
                    and type(user_group.id) is int
                    and -(2**31) <= user_group.id < 2**31
                    and _is_exact_mention_bool(user_group.is_system_group)
                    and _is_exact_mention_bool(user_group.deactivated)
                    and type(user_group.name) is str
                    and (
                        not user_group.is_system_group
                        or (
                            type(SystemGroups.GROUP_DISPLAY_NAME_MAP) is dict
                            and user_group.name in _reference_system_group_mention_labels
                            and SystemGroups.GROUP_DISPLAY_NAME_MAP.get(user_group.name)
                            is _reference_system_group_mention_labels[user_group.name]
                        )
                    )
                ):
                    # Resolve lazy labels under the active Django locale first.
                    prepared_label = f"{get_user_group_mention_display_name(user_group)}"
                    fields = _rust_prepared_group_mention_fields.group_markdown_mention_fields(
                        user_group.id, prepared_label, silent, user_group.deactivated
                    )
                if fields is not None:
                    el = build_mention_span(self.zmd, fields)
                    assert el is not None
                    return el, m.start(), m.end()

                if user_group.deactivated:
                    silent = True

                if not silent:
                    self.zmd.zulip_rendering_result.mentions_user_group_ids.add(user_group.id)
                name = (
                    prepared_label
                    if prepared_label is not None
                    else get_user_group_mention_display_name(user_group)
                )
                user_group_id = str(user_group.id)
            else:
                # Don't highlight @-mentions that don't refer to a valid user
                # group.
                return None, None, None

            el = Element("span")
            el.set("data-user-group-id", user_group_id)
            if silent:
                el.set("class", "user-group-mention silent")
                text = f"{name}"
            else:
                el.set("class", "user-group-mention")
                text = f"@{name}"
            el.text = markdown.util.AtomicString(text)
            return el, m.start(), m.end()
        return None, None, None


class StreamTopicMessageProcessor(CompiledInlineProcessor):
    def find_stream_id(self, name: str) -> int | None:
        db_data: DbData | None = self.zmd.zulip_db_data
        if db_data is None:
            return None
        stream_id = db_data.stream_names.get(name)
        return stream_id

    def is_empty_topic_only_channel(self, name: str) -> bool:
        db_data: DbData | None = self.zmd.zulip_db_data
        if db_data is None:
            return False
        channel_info = db_data.mention_data.get_channel_info(name)
        if channel_info is None:
            return False
        topics_policy = channel_info.topics_policy
        if topics_policy == StreamTopicsPolicyEnum.inherit.value:
            assert self.zmd.zulip_realm is not None
            topics_policy = self.zmd.zulip_realm.topics_policy
        return topics_policy == StreamTopicsPolicyEnum.empty_topic_only.value


class StreamPattern(StreamTopicMessageProcessor):
    @override
    def handleMatch(  # type: ignore[override] # https://github.com/python/mypy/issues/10197
        self, m: Match[str], data: str
    ) -> tuple[Element | str | None, int | None, int | None]:
        name = m.group("stream_name")

        stream_id = self.find_stream_id(name)
        if stream_id is None:
            return None, None, None
        rust_link = channel_links.channel_link(stream_id, name)
        if rust_link is not None:
            return rust_link, m.start(), m.end()
        el = Element("a")
        el.set("class", "stream")
        el.set("data-stream-id", str(stream_id))
        # TODO: We should quite possibly not be specifying the
        # href here and instead having the browser auto-add the
        # href when it processes a message with one of these, to
        # provide more clarity to API clients.
        # Also do the same for StreamTopicPattern.
        stream_url = encode_channel(stream_id, name)
        el.set("href", f"/#narrow/channel/{stream_url}")
        text = f"#{name}"
        el.text = markdown.util.AtomicString(text)
        return el, m.start(), m.end()


class StreamTopicPattern(StreamTopicMessageProcessor):
    def get_with_operand(self, channel_topic: ChannelTopicInfo) -> int | None:
        db_data: DbData | None = self.zmd.zulip_db_data
        if db_data is None:
            return None
        with_operand = db_data.topic_info.get(channel_topic)
        return with_operand

    @override
    def handleMatch(  # type: ignore[override] # https://github.com/python/mypy/issues/10197
        self, m: Match[str], data: str
    ) -> tuple[Element | str | None, int | None, int | None]:
        stream_name = m.group("stream_name")
        topic_name = m.group("topic_name")

        stream_id = self.find_stream_id(stream_name)
        if stream_id is None or topic_name is None:
            return None, None, None
        if topic_name != "" and self.is_empty_topic_only_channel(stream_name):
            # This channel only allows the empty topic, so a non-empty
            # topic can never exist in it; don't linkify it.
            return None, None, None
        channel_topic_object = ChannelTopicInfo(stream_name, topic_name)
        with_operand = self.get_with_operand(channel_topic_object)
        rust_link = channel_links.channel_link(
            stream_id,
            stream_name,
            topic_name=topic_name,
            with_operand=with_operand,
            empty_topic_name=Message.EMPTY_TOPIC_FALLBACK_NAME,
        )
        if rust_link is not None:
            return rust_link, m.start(), m.end()
        el = Element("a")
        el.set("class", "stream-topic")
        el.set("data-stream-id", str(stream_id))
        stream_url = encode_channel(stream_id, stream_name)
        topic_url = encode_hash_component(topic_name)
        if with_operand is not None:
            link = f"/#narrow/channel/{stream_url}/topic/{topic_url}/with/{with_operand}"
        else:
            link = f"/#narrow/channel/{stream_url}/topic/{topic_url}"

        el.set("href", link)

        if topic_name == "":
            topic_el = Element("em")
            topic_el.text = Message.EMPTY_TOPIC_FALLBACK_NAME
            el.text = markdown.util.AtomicString(f"#{stream_name} > ")
            el.append(topic_el)
        else:
            text = TOPIC_LINK_SYNTAX_FOR_DISPLAY.format(
                channel_name=stream_name, topic_name=topic_name
            )
            el.text = markdown.util.AtomicString(text)

        return el, m.start(), m.end()


class StreamTopicMessagePattern(StreamTopicMessageProcessor):
    @override
    def handleMatch(  # type: ignore[override] # https://github.com/python/mypy/issues/10197
        self, m: Match[str], data: str
    ) -> tuple[Element | str | None, int | None, int | None]:
        stream_name = m.group("stream_name")
        topic_name = m.group("topic_name")
        message_id = m.group("message_id")

        stream_id = self.find_stream_id(stream_name)
        if stream_id is None or topic_name is None:
            return None, None, None
        if topic_name != "" and self.is_empty_topic_only_channel(stream_name):
            # This channel only allows the empty topic, so a non-empty
            # topic can never exist in it; don't linkify it.
            return None, None, None
        rust_link = channel_links.channel_link(
            stream_id,
            stream_name,
            topic_name=topic_name,
            message_id=message_id,
            empty_topic_name=Message.EMPTY_TOPIC_FALLBACK_NAME,
        )
        if rust_link is not None:
            return rust_link, m.start(), m.end()
        el = Element("a")
        el.set("class", "message-link")
        stream_url = encode_channel(stream_id, stream_name)
        topic_url = encode_hash_component(topic_name)
        link = f"/#narrow/channel/{stream_url}/topic/{topic_url}/near/{message_id}"
        el.set("href", link)

        if topic_name == "":
            topic_el = Element("em")
            topic_el.text = Message.EMPTY_TOPIC_FALLBACK_NAME
            el.text = markdown.util.AtomicString(f"#{stream_name} > ")
            el.append(topic_el)
            topic_el.tail = markdown.util.AtomicString(" @ 💬")
        else:
            text = f"#{stream_name} > {topic_name} @ 💬"
            el.text = markdown.util.AtomicString(text)

        return el, m.start(), m.end()


def possible_linked_stream_names(content: str) -> set[str]:
    """Returns all stream names referenced in syntax that could be
    channel/topic/message links.

    Does not attempt to filter references in code blocks, but this
    should always be a superset of actual link syntax.
    """
    return {
        *re.findall(STREAM_LINK_REGEX, content, re.VERBOSE),
        *(
            match.group("stream_name")
            for match in re.finditer(STREAM_TOPIC_LINK_REGEX, content, re.VERBOSE)
        ),
        # In theory, we should include
        # `STREAM_TOPIC_MESSAGE_LINK_REGEX` here, but the way channel
        # names are separated, STREAM_TOPIC_LINK_REGEX will have
        # already found them.
    }


def possible_linked_topics(content: str) -> set[ChannelTopicInfo]:
    # Here, we do not consider STREAM_TOPIC_MESSAGE_LINK_REGEX, since
    # our callers only want to process links without a message ID.
    return {
        ChannelTopicInfo(match.group("stream_name"), match.group("topic_name"))
        for match in re.finditer(STREAM_TOPIC_LINK_REGEX, content, re.VERBOSE)
    }


_reference_channel_link_scan = (
    possible_linked_stream_names,
    possible_linked_topics,
    STREAM_LINK_REGEX,
    STREAM_TOPIC_LINK_REGEX,
    re.findall,
    re.finditer,
    re.VERBOSE,
)


def possible_channel_link_references(content: str) -> tuple[set[str], set[ChannelTopicInfo]]:
    native = None
    if _rust_markdown_channel_links is not None:
        native = _rust_markdown_channel_links.possible_markdown_channel_references
    elif (
        _possible_prepared_markdown_channel_references is not None
        and type(content) is str
        and possible_linked_stream_names is _reference_channel_link_scan[0]
        and possible_linked_topics is _reference_channel_link_scan[1]
        and STREAM_LINK_REGEX is _reference_channel_link_scan[2]
        and STREAM_TOPIC_LINK_REGEX is _reference_channel_link_scan[3]
        and re.findall is _reference_channel_link_scan[4]
        and re.finditer is _reference_channel_link_scan[5]
        and re.VERBOSE is _reference_channel_link_scan[6]
    ):
        native = _possible_prepared_markdown_channel_references
    if native is not None:
        references: tuple[set[str], set[tuple[str, str]]] | None = native(content)
        if references is not None:
            channels, topics = references
            return channels, {ChannelTopicInfo(channel, topic) for channel, topic in topics}
    return possible_linked_stream_names(content), possible_linked_topics(content)


class AlertWordNotificationProcessor(markdown.preprocessors.Preprocessor):
    allowed_before_punctuation = {" ", "\n", "(", '"', ".", ",", "'", ";", "[", "*", "`", ">"}
    allowed_after_punctuation = {
        " ",
        "\n",
        ")",
        '",',
        "?",
        ":",
        ".",
        ",",
        "'",
        ";",
        "]",
        "!",
        "*",
        "`",
    }

    def __init__(self, zmd: "ZulipMarkdown") -> None:
        super().__init__(zmd)
        self.zmd = zmd

    def check_valid_start_position(self, content: str, index: int) -> bool:
        if index <= 0 or content[index] in self.allowed_before_punctuation:
            return True
        return False

    def check_valid_end_position(self, content: str, index: int) -> bool:
        if index >= len(content) or content[index] in self.allowed_after_punctuation:
            return True
        return False

    @override
    def run(self, lines: list[str]) -> list[str]:
        db_data: DbData | None = self.zmd.zulip_db_data
        if db_data is not None:
            # We check for alert words here, the set of which are
            # dependent on which users may see this message.
            #
            # Our caller passes in the list of possible_words.  We
            # don't do any special rendering; we just append the alert words
            # we find to the set self.zmd.zulip_rendering_result.user_ids_with_alert_words.

            realm_alert_words_automaton = db_data.realm_alert_words_automaton
            if realm_alert_words_automaton is None:
                return lines

            content = "\n".join(lines).lower()
            if isinstance(realm_alert_words_automaton, ahocorasick.Automaton):
                for end_index, (original_value, user_ids) in realm_alert_words_automaton.iter(
                    content
                ):
                    if self.check_valid_start_position(
                        content, end_index - len(original_value)
                    ) and self.check_valid_end_position(content, end_index + 1):
                        self.zmd.zulip_rendering_result.user_ids_with_alert_words.update(user_ids)
            else:
                self.zmd.zulip_rendering_result.user_ids_with_alert_words.update(
                    realm_alert_words_automaton.match_user_ids(
                        content.encode("utf-8", "surrogatepass")
                    )
                )
        return lines


class LinkInlineProcessor(markdown.inlinepatterns.LinkInlineProcessor):
    def __init__(self, pattern: str, zmd: "ZulipMarkdown") -> None:
        super().__init__(pattern, zmd)
        self.zmd = zmd

    def zulip_specific_link_changes(self, el: Element) -> Element | None:
        href = el.get("href")
        assert href is not None

        # Sanitize URL or don't parse link. See linkify_tests in markdown_test_cases for banned syntax.
        href = sanitize_url(self.unescape(href.strip()))
        if href is None:
            return None  # no-op; the link is not processed.

        # Rewrite local links to be relative
        db_data: DbData | None = self.zmd.zulip_db_data
        href = rewrite_local_links_to_relative(db_data, href)

        # Make changes to <a> tag attributes
        el.set("href", href)

        if (
            el.get("title") == "zulip-message-reply"
            and href.startswith(("#narrow/channel/", "#narrow/dm/"))
            and re.search(r"/near/[0-9]+$", href)
        ):
            el.attrib.pop("title")
            el.set("class", "message-reply-link")
            label = el.text or ""
            separator = " | " if " | " in label else " &#183; "
            sender, _, excerpt = label.partition(separator)
            if sender and excerpt:
                el.text = ""
                SubElement(
                    el, "strong", {"class": "message-reply-sender", "dir": "auto"}
                ).text = markdown.util.AtomicString(sender)
                SubElement(
                    el, "span", {"class": "message-reply-excerpt", "dir": "auto"}
                ).text = markdown.util.AtomicString(excerpt)
                return el

        # Show link href if title is empty
        if not el.text or not el.text.strip():
            el.text = href

        # Prevent linkifiers from running on the content of a Markdown link, breaking up the link.
        # This is a monkey-patch, but it might be worth sending a version of this change upstream.
        el.text = markdown.util.AtomicString(el.text)

        return el

    @override
    def handleMatch(  # type: ignore[override] # https://github.com/python/mypy/issues/10197
        self, m: Match[str], data: str
    ) -> tuple[Element | str | None, int | None, int | None]:
        ret = super().handleMatch(m, data)
        if ret[0] is not None:
            el, match_start, index = ret
            assert isinstance(el, Element)
            el = self.zulip_specific_link_changes(el)
            if el is not None:
                return el, match_start, index
        return None, None, None


class AudioInlineProcessor(markdown.inlinepatterns.LinkInlineProcessor):
    def __init__(self, pattern: str, zmd: "ZulipMarkdown") -> None:
        super().__init__(pattern, zmd)
        self.zmd = zmd

    def is_supported_audio_url(self, url: str) -> bool:
        url_type = guess_type(url)[0]
        return url_type in AUDIO_INLINE_MIME_TYPES

    def maybe_audio_element(self, src: str, title: str) -> Element | None:
        el = Element("audio")
        el.set("src", src)
        title = title.strip()
        if title:
            el.set("title", title)

        return self.zulip_specific_src_changes(el)

    def zulip_specific_src_changes(self, el: Element) -> Element | None:
        src = el.get("src")
        assert src is not None

        # Sanitize URL or don't parse link. See linkify_tests in markdown_test_cases for banned syntax.
        src = sanitize_url(self.unescape(src.strip()))
        if src is None:
            return None  # no-op; the link is not processed.

        # Rewrite local links to be relative
        db_data: DbData | None = self.zmd.zulip_db_data
        src = rewrite_local_links_to_relative(db_data, src)
        maybe_add_attachment_path_id(src, self.zmd)

        if src.startswith("/user_uploads/") and db_data:
            path_id = src.removeprefix("/user_uploads/")

            # We should have pulled the previewable path ids from
            # from the database before rendering; If the path_id
            # is not found, then it is not a previewable MIME type.
            if path_id not in db_data.user_upload_previews.audio_path_ids:
                return None

        elif not self.is_supported_audio_url(src):
            return None

        # Make changes to <audio> tag attributes
        if is_static_or_current_realm_url(src, self.zmd.zulip_realm):
            # Don't rewrite audios on our own site (e.g. user uploads).
            el.set("src", src)
        else:
            el.set("src", get_camo_url(src))

        el.set("controls", "controls")
        el.set("preload", "metadata")

        if src != el.get("src"):
            el.set("data-original-url", src)

        return el

    @override
    def handleMatch(  # type: ignore[override] # https://github.com/python/mypy/issues/10197
        self, m: Match[str], data: str
    ) -> tuple[Element | str | None, int | None, int | None]:
        title, index, handled = self.getText(data, m.end(0))
        if not handled:
            return None, None, None

        src, non_src, index, handled = self.getLink(data, index)
        if not handled or non_src is not None:
            return None, None, None

        el = self.maybe_audio_element(src, title)

        if el is not None:
            return el, m.start(0), index

        return None, None, None


class ImageInlineProcessor(markdown.inlinepatterns.ImageInlineProcessor):
    def __init__(self, pattern: str, zmd: "ZulipMarkdown") -> None:
        super().__init__(pattern, zmd)
        self.zmd = zmd

    def zulip_specific_src_changes(self, img: Element) -> Element | None:
        # function partially copied from LinkInlineProcessor.zulip_specific_link_changes
        src = img.get("src")
        assert src is not None

        # Sanitize URL or don't parse image. See linkify_tests in markdown_test_cases for banned syntax.
        src = sanitize_url(self.unescape(src.strip()))
        if src is None:
            return None  # no-op; the image is not processed.

        # Rewrite local links to be relative
        db_data: DbData | None = self.zmd.zulip_db_data
        src = rewrite_local_links_to_relative(db_data, src)
        maybe_add_attachment_path_id(src, self.zmd)

        # We only support Markdown image syntax for uploaded files
        if not src.startswith("/user_uploads/"):
            return None

        path_id = src[len("/user_uploads/") :]

        # We should have pulled the preview data for this image
        # (even if that's "no preview yet") from the database
        # before rendering; Else, its header didn't parse as
        # a valid image type which libvips handles.
        if not db_data or path_id not in db_data.user_upload_previews.image_metadata:
            return None
        else:
            assert path_id in db_data.user_upload_previews.image_metadata
            metadata = db_data.user_upload_previews.image_metadata[path_id]

        # Insert a placeholder image spinner.  We post-process
        # this content (see rewrite_thumbnailed_images in
        # zerver.lib.thumbnail), looking specifically for this
        # tag, and may re-write it into the thumbnail URL if it
        # already exists when the message is sent.
        img.set("data-original-src", src)
        img.set("class", "inline-image image-loading-placeholder")
        img.set("src", "/static/images/loading/loader-black.svg")
        img.set(
            "data-original-dimensions",
            f"{metadata.original_width_px}x{metadata.original_height_px}",
        )
        if metadata.original_content_type:
            img.set(
                "data-original-content-type",
                metadata.original_content_type,
            )

        # Update message.has_image attribute.
        self.zmd.zulip_rendering_result.has_image = True

        return img

    @override
    def handleMatch(  # type: ignore[override] # https://github.com/python/mypy/issues/10197
        self, m: Match[str], data: str
    ) -> tuple[Element | str | None, int | None, int | None]:
        ret = super().handleMatch(m, data)
        if ret[0] is not None:
            img, match_start, index = ret
            assert isinstance(img, Element)
            img = self.zulip_specific_src_changes(img)
            if img is not None:
                return img, match_start, index
        return None, None, None


def get_sub_registry(r: markdown.util.Registry[T], keys: list[str]) -> markdown.util.Registry[T]:
    # Registry is a new class added by Python-Markdown to replace OrderedDict.
    # Since Registry doesn't support .keys(), it is easier to make a new
    # object instead of removing keys from the existing object.
    new_r = markdown.util.Registry[T]()
    for k in keys:
        new_r.register(r[k], k, r.get_index_for_name(k))
    return new_r


# This is used as a "linkifiers_key" for linkifiers_for_realm when
# there is no realm (e.g. docs)
DEFAULT_MARKDOWN_KEY = -1


class ZulipMarkdown(markdown.Markdown):
    output_formats = {**markdown.Markdown.output_formats, "html": to_html_string}

    zulip_message: Message | None
    zulip_realm: Realm | None
    zulip_db_data: DbData | None
    zulip_rendering_result: MessageRenderingResult
    image_preview_enabled: bool
    url_embed_preview_enabled: bool
    url_embed_data: dict[str, UrlEmbedData | None] | None

    def __init__(
        self,
        linkifiers: list[LinkifierDict],
        linkifiers_key: int,
        email_gateway: bool,
    ) -> None:
        self.linkifiers = linkifiers
        self.linkifiers_key = linkifiers_key
        self.email_gateway = email_gateway

        super().__init__(
            extensions=[
                nl2br.makeExtension(),
                TableExtension(),
                codehilite.makeExtension(
                    linenums=False,
                    guess_lang=False,
                ),
            ],
        )
        self.set_output_format("html")

    @override
    def build_parser(self) -> Self:
        # Build the parser using selected default features from Python-Markdown.
        # The complete list of all available processors can be found in the
        # super().build_parser() function.
        #
        # Note: for any Python-Markdown updates, manually check if we want any
        # of the new features added upstream or not; they wouldn't get
        # included by default.
        self.preprocessors = self.build_preprocessors()
        self.parser = self.build_block_parser()
        self.inlinePatterns = self.build_inlinepatterns()
        self.treeprocessors = self.build_treeprocessors()
        self.postprocessors = self.build_postprocessors()
        return self

    def build_preprocessors(self) -> markdown.util.Registry[markdown.preprocessors.Preprocessor]:
        # We disable the following preprocessors from upstream:
        #
        # html_block - insecure
        # reference - references don't make sense in a chat context.
        preprocessors = markdown.util.Registry[markdown.preprocessors.Preprocessor]()
        preprocessors.register(MarkdownListPreprocessor(self), "hanging_lists", 35)
        preprocessors.register(ZulipNormalizeWhitespace(self), "normalize_whitespace", 30)
        preprocessors.register(fenced_code.FencedBlockPreprocessor(self), "fenced_code_block", 25)
        preprocessors.register(
            AlertWordNotificationProcessor(self), "custom_text_notifications", 20
        )
        return preprocessors

    def build_block_parser(self) -> BlockParser:
        # We disable the following blockparsers from upstream:
        #
        # indent - replaced by ours
        # setextheader - disabled; we only support hashheaders for headings
        # olist - replaced by ours
        # ulist - replaced by ours
        # quote - replaced by ours
        parser = BlockParser(self)
        parser.blockprocessors.register(EmptyBlockProcessor(parser), "empty", 95)
        parser.blockprocessors.register(ListIndentProcessor(parser), "indent", 90)
        if not self.email_gateway:
            parser.blockprocessors.register(CodeBlockProcessor(parser), "code", 85)
        parser.blockprocessors.register(HashHeaderProcessor(parser), "hashheader", 80)
        # We get priority 75 from 'table' extension
        parser.blockprocessors.register(HRProcessor(parser), "hr", 70)
        parser.blockprocessors.register(OListProcessor(parser), "olist", 65)
        parser.blockprocessors.register(UListProcessor(parser), "ulist", 60)
        parser.blockprocessors.register(BlockQuoteProcessor(parser), "quote", 55)
        # We get priority 51 from our 'include' extension
        parser.blockprocessors.register(ParagraphProcessor(parser), "paragraph", 50)
        return parser

    def build_inlinepatterns(self) -> markdown.util.Registry[markdown.inlinepatterns.Pattern]:
        # We disable the following upstream inline patterns:
        #
        # backtick -        replaced by ours
        # escape -          probably will re-add at some point.
        # link -            replaced by ours
        # image_link -      replaced by ours
        # autolink -        replaced by ours
        # automail -        replaced by ours
        # linebreak -       we use nl2br and consider that good enough
        # html -            insecure
        # reference -       references not useful
        # image_reference - references not useful
        # short_reference - references not useful
        # ---------------------------------------------------
        # strong_em -       for these three patterns,
        # strong2 -         we have our own versions where
        # emphasis2 -       we disable _ for bold and emphasis

        # Declare regexes for clean single line calls to .register().
        #
        # Custom strikethrough syntax: ~~foo~~
        # Custom bold syntax: **foo** but not __foo__
        # str inside ** must start and end with a word character
        # it need for things like "const char *x = (char *)y"
        TEX_RE = r"\B(?<!\$)\$\$(?P<body>[^\n_$](\\\$|[^$\n])*)\$\$(?!\$)\B"
        TIMESTAMP_RE = r"<time:(?P<time>[^>]*?)>"

        # Add inline patterns.  We use a custom numbering of the
        # rules, that preserves the order from upstream but leaves
        # space for us to add our own.
        reg = markdown.util.Registry[markdown.inlinepatterns.Pattern]()
        reg.register(BacktickInlineProcessor(markdown.inlinepatterns.BACKTICK_RE), "backtick", 105)
        reg.register(
            emphasis.tag_pattern(emphasis.STOCK_PATTERNS["strong,em"], "strong,em"),
            "strong_em",
            100,
        )
        reg.register(UserMentionPattern(mention.MENTIONS_RE, self), "usermention", 95)
        tex = Tex(TEX_RE, self)
        tex.compiled_re = tex_pattern(tex.compiled_re)
        reg.register(tex, "tex", 90)
        reg.register(
            StreamTopicMessagePattern(get_compiled_stream_topic_message_link_regex(), self),
            "stream_topic_message",
            89,
        )
        reg.register(StreamTopicPattern(get_compiled_stream_topic_link_regex(), self), "topic", 87)
        reg.register(StreamPattern(get_compiled_stream_link_regex(), self), "stream", 85)
        reg.register(Timestamp(TIMESTAMP_RE), "timestamp", 75)
        reg.register(
            UserGroupMentionPattern(mention.USER_GROUP_MENTIONS_RE, self), "usergroupmention", 65
        )
        reg.register(LinkInlineProcessor(markdown.inlinepatterns.LINK_RE, self), "link", 60)
        # We register higher priority on audio patterns, as the processing logic will pass things
        # onto image patterns in the absence of a supported audio type
        reg.register(AudioInlineProcessor(markdown.inlinepatterns.IMAGE_LINK_RE, self), "audio", 58)
        reg.register(ImageInlineProcessor(markdown.inlinepatterns.IMAGE_LINK_RE, self), "image", 57)
        reg.register(AutoLink(get_web_link_regex(), self), "autolink", 55)
        # Reserve priority 45-54 for linkifiers
        reg = self.register_linkifiers(reg)
        reg.register(
            markdown.inlinepatterns.HtmlInlineProcessor(markdown.inlinepatterns.ENTITY_RE, self),
            "entity",
            40,
        )
        reg.register(
            emphasis.tag_pattern(emphasis.STOCK_PATTERNS["strong"], "strong"), "strong", 35
        )
        reg.register(emphasis.tag_pattern(emphasis.STOCK_PATTERNS["em"], "em"), "emphasis", 30)
        reg.register(emphasis.tag_pattern(emphasis.STOCK_PATTERNS["del"], "del"), "del", 25)
        reg.register(
            markdown.inlinepatterns.SimpleTextInlineProcessor(
                markdown.inlinepatterns.NOT_STRONG_RE
            ),
            "not_strong",
            20,
        )
        reg.register(Emoji(EMOJI_REGEX, self), "emoji", 15)
        reg.register(EmoticonTranslation(EMOTICON_RE, self), "translate_emoticons", 10)
        # We get priority 5 from 'nl2br' extension
        reg.register(UnicodeEmoji(cast(Pattern[str], POSSIBLE_EMOJI_RE), self), "unicodeemoji", 0)
        return reg

    def register_linkifiers(
        self, registry: markdown.util.Registry[markdown.inlinepatterns.Pattern]
    ) -> markdown.util.Registry[markdown.inlinepatterns.Pattern]:
        for linkifier in self.linkifiers:
            pattern = linkifier["pattern"]
            registry.register(
                LinkifierPattern(pattern, linkifier["url_template"], self),
                f"linkifiers/{pattern}",
                45,
            )
        return registry

    def build_treeprocessors(self) -> markdown.util.Registry[markdown.treeprocessors.Treeprocessor]:
        # Here we build all the processors from upstream, plus a few of our own.
        treeprocessors = markdown.util.Registry[markdown.treeprocessors.Treeprocessor]()
        # We get priority 30 from 'hilite' extension
        treeprocessors.register(InlineProcessor(self), "inline", 25)
        treeprocessors.register(PrettifyTreeprocessor(self), "prettify", 20)
        treeprocessors.register(UnescapeTreeprocessor(self), "unescape", 18)
        treeprocessors.register(
            InlineInterestingLinkProcessor(self), "inline_interesting_links", 15
        )
        if settings.CAMO_URI:
            treeprocessors.register(InlineImageProcessor(self), "rewrite_images_proxy", 10)
            treeprocessors.register(InlineVideoProcessor(self), "rewrite_videos_proxy", 10)
        return treeprocessors

    def build_postprocessors(self) -> markdown.util.Registry[markdown.postprocessors.Postprocessor]:
        postprocessors = markdown.util.Registry[markdown.postprocessors.Postprocessor]()
        postprocessors.register(postprocessing.RawHtmlPostprocessor(self), "raw_html", 20)
        postprocessors.register(postprocessing.AndSubstitutePostprocessor(), "amp_substitute", 15)
        return postprocessors


def make_md_engine(linkifiers_key: int, email_gateway: bool) -> ZulipMarkdown:
    return ZulipMarkdown(
        linkifiers=linkifiers_for_realm(linkifiers_key),
        linkifiers_key=linkifiers_key,
        email_gateway=email_gateway,
    )


# Split the topic name into multiple sections so that we can easily use
# our common single link matching regex on it.
basic_link_splitter = re.compile(r"[ !;\),\'\"]")

_topic_link_scan_callbacks = (
    re.match,
    get_web_link_regex,
    web_link_regex,
    list_of_tlds,
    urlsplit,
    basic_link_splitter,
)


def percent_escape_format_string(format_string: str) -> str:
    # Find percent-encoded bytes and escape them from the python
    # interpolation.  That is:
    #     %(foo)s -> %(foo)s
    #     %%      -> %%
    #     %ab     -> %%ab
    #     %%ab    -> %%ab
    #     %%%ab   -> %%%%ab
    #
    # We do this here, rather than before storing, to make edits
    # to the underlying linkifier more straightforward, and
    # because JS does not have a real formatter.
    return re.sub(r"(?<!%)(%%)*%([a-fA-F0-9][a-fA-F0-9])", r"\1%%\2", format_string)


@dataclass
class TopicLinkMatch:
    url: str
    text: str
    index: int
    precedence: int | None


# Security note: We don't do any HTML escaping in this
# function on the URLs; they are expected to be HTML-escaped when
# rendered by clients (just as links rendered into message bodies
# are validated and escaped inside `url_to_a`).
@cache_for_current_request
def topic_links(linkifiers_key: int, topic_name: str) -> list[dict[str, str]]:
    matches: list[TopicLinkMatch] = []
    linkifiers = linkifiers_for_realm(linkifiers_key)
    precedence = 0

    options = re2.Options()
    options.log_errors = False
    for linkifier in linkifiers:
        raw_pattern = linkifier["pattern"]
        prepared_url_template = uri_template.URITemplate(linkifier["url_template"])
        try:
            pattern = re2.compile(prepare_linkifier_pattern(raw_pattern), options=options)
        except re2.error:
            # An invalid regex shouldn't be possible here, and logging
            # here on an invalid regex would spam the logs with every
            # message sent; simply move on.
            continue
        pos = 0
        while pos < len(topic_name):
            m = pattern.search(topic_name, pos)
            if m is None:
                break

            match_details = m.groupdict()
            match_text = match_details[OUTER_CAPTURE_GROUP]

            # Adjust the start point of the match for the next
            # iteration -- we rewind the non-word character at the
            # end, if there was one, so a potential next match can
            # also use it.
            pos = m.end() - len(match_details[AFTER_CAPTURE_GROUP])

            # We format the linkifier's url string using the matched text.
            # Also, we include the matched text in the response, so that our clients
            # don't have to implement any logic of their own to get back the text.
            matches += [
                TopicLinkMatch(
                    url=prepared_url_template.expand(**match_details),
                    text=match_text,
                    index=m.start(),
                    precedence=precedence,
                )
            ]
        precedence += 1

    native = native_topic_links.plan(topic_name, matches)
    if native is not None:
        return native

    # Sort the matches beforehand so we favor the match with a higher priority and tie-break with the starting index.
    # Note that we sort it before processing the raw URLs so that linkifiers will be prioritized over them.
    matches.sort(key=lambda k: (k.precedence, k.index))

    pos = 0
    # Also make raw URLs navigable.
    while pos < len(topic_name):
        # Assuming that basic_link_splitter matches 1 character,
        # we match segments of the string for URL divided by the matched character.
        next_split = basic_link_splitter.search(topic_name, pos)
        end = next_split.start() if next_split is not None else len(topic_name)
        # We have to match the substring because LINK_REGEX
        # matches the start of the entire string with "^"
        link_match = re.match(get_web_link_regex(), topic_name[pos:end])
        if link_match:
            actual_match_url = link_match.group("url")
            result = urlsplit(actual_match_url)
            if not result.scheme:
                if not result.netloc:
                    i = (result.path + "/").index("/")
                    result = result._replace(netloc=result.path[:i], path=result.path[i:])
                url = result._replace(scheme="https").geturl()
            else:
                url = actual_match_url
            matches.append(
                TopicLinkMatch(
                    url=url,
                    text=actual_match_url,
                    index=pos,
                    precedence=None,
                )
            )
        # Move pass the next split point, and start matching the URL from there
        pos = end + 1

    selected = native_topic_links.select(matches)
    if selected is not None:
        return selected

    def are_matches_overlapping(match_a: TopicLinkMatch, match_b: TopicLinkMatch) -> bool:
        return (match_b.index <= match_a.index < match_b.index + len(match_b.text)) or (
            match_a.index <= match_b.index < match_a.index + len(match_a.text)
        )

    # The following removes overlapping intervals depending on the precedence of linkifier patterns.
    # This uses the same algorithm implemented in web/src/markdown.js.
    # To avoid mutating matches inside the loop, the final output gets appended to another list.
    applied_matches: list[TopicLinkMatch] = []
    for current_match in matches:
        # When the current match does not overlap with all existing matches,
        # we are confident that the link should present in the final output because
        #  1. Given that the links are sorted by precedence, the current match has the highest priority
        #     among the matches to be checked.
        #  2. None of the matches with higher priority overlaps with the current match.
        # This might be optimized to search for overlapping matches in O(logn) time,
        # but it is kept as-is since performance is not critical for this codepath and for simplicity.
        if all(
            not are_matches_overlapping(old_match, current_match) for old_match in applied_matches
        ):
            applied_matches.append(current_match)
    # We need to sort applied_matches again because the links were previously ordered by precedence.
    applied_matches.sort(key=lambda v: v.index)
    return [{"url": match.url, "text": match.text} for match in applied_matches]


# We want to log Markdown parser failures, but shouldn't log the actual input
# message for privacy reasons.  The compromise is to replace all alphanumeric
# characters with 'x'.
#
# We also use repr() to improve reproducibility, and to escape terminal control
# codes, which can do surprisingly nasty things.
_privacy_re = re.compile(r"\w")


def privacy_clean_markdown(content: str) -> str:
    return repr(_privacy_re.sub("x", content))


def do_convert(
    content: str,
    realm_alert_words_automaton: AlertWordAutomaton | None = None,
    message: Message | None = None,
    message_realm: Realm | None = None,
    sent_by_bot: bool = False,
    translate_emoticons: bool = False,
    url_embed_data: dict[str, UrlEmbedData | None] | None = None,
    mention_data: MentionData | None = None,
    email_gateway: bool = False,
    no_previews: bool = False,
    acting_user: UserProfile | None = None,
) -> MessageRenderingResult:
    """Convert Markdown to HTML, with Zulip-specific settings and hacks."""
    # This logic is a bit convoluted, but the overall goal is to support a range of use cases:
    # * Nothing is passed in other than content -> just run default options (e.g. for docs)
    # * message is passed, but no realm is -> look up realm from message
    # * message_realm is passed -> use that realm for Markdown purposes
    if message is not None and message_realm is None:
        message_realm = message.get_realm()
    if message_realm is None:
        linkifiers_key = DEFAULT_MARKDOWN_KEY
    else:
        linkifiers_key = message_realm.id

    if message and hasattr(message, "id") and message.id:
        logging_message_id = "id# " + str(message.id)
    else:
        logging_message_id = "unknown"

    md_engine = make_md_engine(linkifiers_key, email_gateway)

    # Filters such as UserMentionPattern need a message.
    rendering_result: MessageRenderingResult = MessageRenderingResult(
        rendered_content="",
        mentions_topic_wildcard=False,
        mentions_stream_wildcard=False,
        mentions_user_ids=set(),
        mentions_user_group_ids=set(),
        alert_words=set(),
        links_for_preview=set(),
        user_ids_with_alert_words=set(),
        potential_attachment_path_ids=[],
        thumbnail_spinners=set(),
        has_image=False,
        has_link=False,
    )

    md_engine.zulip_message = message
    md_engine.zulip_rendering_result = rendering_result
    md_engine.zulip_realm = message_realm
    md_engine.zulip_db_data = None  # for now
    md_engine.image_preview_enabled = image_preview_enabled(message, message_realm, no_previews)
    md_engine.url_embed_preview_enabled = url_embed_preview_enabled(
        message, message_realm, no_previews
    )
    md_engine.url_embed_data = url_embed_data

    # Pre-fetch data from the DB that is used in the Markdown thread
    user_upload_previews = None
    if message_realm is not None:
        # Here we fetch the data structures needed to render
        # mentions/stream mentions from the database, but only
        # if there is syntax in the message that might use them, since
        # the fetches are somewhat expensive and these types of syntax
        # are uncommon enough that it's a useful optimization.

        message_sender = None
        if message is not None:
            message_sender = message.sender

        if mention_data is None:
            mention_backend = MentionBackend(message_realm.id)
            mention_data = MentionData(mention_backend, content, message_sender)

        if acting_user is None:
            acting_user = message_sender

        stream_names, linked_stream_topic_data = possible_channel_link_references(content)
        stream_name_info = mention_data.get_stream_name_map(stream_names, acting_user=acting_user)

        topic_info = mention_data.get_topic_info_map(
            linked_stream_topic_data, acting_user=acting_user
        )

        if content_has_emoji_syntax(content):
            active_realm_emoji = get_name_keyed_dict_for_active_realm_emoji(message_realm.id)
        else:
            active_realm_emoji = {}

        user_upload_previews = manifest_and_get_user_upload_previews(message_realm.id, content)
        md_engine.zulip_db_data = DbData(
            realm_alert_words_automaton=realm_alert_words_automaton,
            mention_data=mention_data,
            active_realm_emoji=active_realm_emoji,
            realm_url=message_realm.url,
            sent_by_bot=sent_by_bot,
            stream_names=stream_name_info,
            topic_info=topic_info,
            translate_emoticons=translate_emoticons,
            user_upload_previews=user_upload_previews,
        )

    try:
        # Spend at most 5 seconds rendering; this protects the backend
        # from being overloaded by bugs (e.g. Markdown logic that is
        # extremely inefficient in corner cases) as well as user
        # errors (e.g. a linkifier that makes some syntax
        # infinite-loop).
        rendering_result.rendered_content = unsafe_timeout(5, lambda: md_engine.convert(content))

        # Post-process the result with the rendered image previews:
        if user_upload_previews is not None:
            content_with_thumbnails, thumbnail_spinners = rewrite_thumbnailed_images(
                rendering_result.rendered_content, user_upload_previews.image_metadata
            )
            rendering_result.thumbnail_spinners = thumbnail_spinners
            if content_with_thumbnails is not None:
                rendering_result.rendered_content = content_with_thumbnails

        # Update the has_link and has_image on message based on the rendering result.
        # This way if a message's content is edited these attributes are still accurate.
        if message is not None:
            message.has_image = rendering_result.has_image
            message.has_link = rendering_result.has_link

        # Throw an exception if the content is huge; this protects the
        # rest of the codebase from any bugs where we end up rendering
        # something huge.
        MAX_MESSAGE_LENGTH = settings.MAX_MESSAGE_LENGTH
        if len(rendering_result.rendered_content) > MAX_MESSAGE_LENGTH * 100:
            raise MarkdownRenderingError(
                f"Rendered content exceeds {MAX_MESSAGE_LENGTH * 100} characters (message {logging_message_id})"
            )
        return rendering_result
    except Exception:
        cleaned = privacy_clean_markdown(content)
        markdown_logger.exception(
            "Exception in Markdown parser; input (sanitized) was: %s\n (message %s)",
            cleaned,
            logging_message_id,
        )

        raise MarkdownRenderingError


markdown_time_start = 0.0
markdown_total_time = 0.0
markdown_total_requests = 0


def get_markdown_time() -> float:
    return markdown_total_time


def get_markdown_requests() -> int:
    return markdown_total_requests


def markdown_stats_start() -> None:
    global markdown_time_start
    markdown_time_start = time.time()


def markdown_stats_finish() -> None:
    global markdown_total_time, markdown_total_requests
    markdown_total_requests += 1
    markdown_total_time += time.time() - markdown_time_start


def markdown_convert(
    content: str,
    realm_alert_words_automaton: AlertWordAutomaton | None = None,
    message: Message | None = None,
    message_realm: Realm | None = None,
    sent_by_bot: bool = False,
    translate_emoticons: bool = False,
    url_embed_data: dict[str, UrlEmbedData | None] | None = None,
    mention_data: MentionData | None = None,
    email_gateway: bool = False,
    no_previews: bool = False,
    acting_user: UserProfile | None = None,
) -> MessageRenderingResult:
    markdown_stats_start()
    ret = do_convert(
        content,
        realm_alert_words_automaton,
        message,
        message_realm,
        sent_by_bot,
        translate_emoticons,
        url_embed_data,
        mention_data,
        email_gateway,
        no_previews=no_previews,
        acting_user=acting_user,
    )
    markdown_stats_finish()
    return ret


def render_message_markdown(
    message: Message,
    content: str,
    realm: Realm | None = None,
    realm_alert_words_automaton: AlertWordAutomaton | None = None,
    url_embed_data: dict[str, UrlEmbedData | None] | None = None,
    mention_data: MentionData | None = None,
    email_gateway: bool = False,
    acting_user: UserProfile | None = None,
    no_previews: bool = False,
) -> MessageRenderingResult:
    """
    This is basically just a wrapper for do_render_markdown.
    """

    if realm is None:
        realm = message.get_realm()

    sender = message.sender
    sent_by_bot = sender.is_bot
    translate_emoticons = sender.translate_emoticons

    rendering_result = markdown_convert(
        content,
        realm_alert_words_automaton=realm_alert_words_automaton,
        message=message,
        message_realm=realm,
        sent_by_bot=sent_by_bot,
        translate_emoticons=translate_emoticons,
        url_embed_data=url_embed_data,
        mention_data=mention_data,
        email_gateway=email_gateway,
        no_previews=no_previews,
        acting_user=acting_user,
    )

    return rendering_result


def get_markdown_link_for_url(filename: str, url: str) -> str:
    native = getattr(_attachment_link_backend, "format_prepared_markdown_attachment_link", None)
    if callable(native):
        rendered = cast("str | None", native(filename, url))
        if rendered is not None:
            return rendered
    # Our markdown has no escaping, so we cannot link any
    # text containing brackets; strip them from the
    # filename we're linking.
    filename = re.sub(r"\[|\]", "", filename)
    return f"[{filename}]({url})"


_original_markdown_link_for_url = get_markdown_link_for_url


def get_markdown_image_for_url(filename: str, url: str) -> str:
    if get_markdown_link_for_url is _original_markdown_link_for_url:
        native = getattr(
            _attachment_link_backend, "format_prepared_markdown_attachment_image", None
        )
        if callable(native):
            rendered = cast("str | None", native(filename, url))
            if rendered is not None:
                return rendered
    return f"!{get_markdown_link_for_url(filename, url)}"


_native_emoji_callbacks = (
    make_emoji,
    make_realm_emoji,
    translate_emoticons,
    emoji_to_hex_codepoint,
    unqualify_emoji,
)
_native_unicode_emoji_patterns = (POSSIBLE_EMOJI_RE, TEXT_PRESENTATION_RE)
_native_timestamp_types = (datetime, timezone, Element, markdown.util.AtomicString)
_native_autolink_callbacks = (
    url_to_a,
    web_link_regex,
    list_of_tlds,
    Element,
    markdown.util.AtomicString,
)
_native_link_callbacks = (
    LinkInlineProcessor.getText,
    LinkInlineProcessor.getLink,
    LinkInlineProcessor.unescape,
    LinkInlineProcessor.zulip_specific_link_changes,
    markdown.inlinepatterns.dequote,
    markdown.inlinepatterns.LinkInlineProcessor.handleMatch,
    sanitize_url,
    rewrite_local_links_to_relative,
    urlsplit,
    urlunsplit,
)
_native_link_patterns = (
    LinkInlineProcessor.RE_LINK,
    LinkInlineProcessor.RE_TITLE_CLEAN,
    markdown.inlinepatterns.LINK_RE,
)

_native_channel_callbacks = (
    StreamTopicMessageProcessor.find_stream_id,
    StreamTopicMessageProcessor.is_empty_topic_only_channel,
    StreamTopicPattern.get_with_operand,
    MentionData.get_channel_info,
    encode_channel,
    encode_hash_component,
    channel_links.channel_link,
)
_native_channel_patterns = (
    get_compiled_stream_link_regex(),
    get_compiled_stream_topic_link_regex(),
    get_compiled_stream_topic_message_link_regex(),
)
_native_channel_url_callbacks = (
    urlparse.quote,
    urlparse.quote_from_bytes,
    getattr(url_encoding._rust_url_fragments, "encode_narrow_hash_component", None),
    getattr(channel_links._rust_channel_spans, "markdown_channel_link_fields", None),
)
_native_channel_url_replacements = url_encoding.hash_replacements.copy()
_native_channel_topic_display = TOPIC_LINK_SYNTAX_FOR_DISPLAY
_native_channel_topic_type = ChannelTopicInfo
_native_channel_topic_callbacks = (
    ChannelTopicInfo.__init__,
    ChannelTopicInfo.__hash__,
    ChannelTopicInfo.__eq__,
)
_native_channel_realm_topics_policy = vars(Realm)["topics_policy"]

_native_mention_patterns = (mention.MENTIONS_RE, mention.USER_GROUP_MENTIONS_RE)
_native_mention_callbacks = (
    MentionData.get_user_by_name,
    MentionData.get_user_by_id,
    MentionData.get_user_group,
    mention.user_mention_matches_topic_wildcard,
    mention.user_mention_matches_stream_wildcard,
    get_user_group_mention_display_name,
)

_native_mention_field_callbacks = (
    build_mention_span,
    getattr(_rust_markdown_inline_mentions, "user_markdown_mention_fields", None),
    getattr(_rust_markdown_inline_mentions, "group_markdown_mention_fields", None),
)
_native_mention_re_match = re.match
_native_mention_system_names = SystemGroups.GROUP_DISPLAY_NAME_MAP.copy()

_native_media_pattern = markdown.inlinepatterns.IMAGE_LINK_RE
_native_media_audio_callbacks = (
    AudioInlineProcessor.maybe_audio_element,
    AudioInlineProcessor.zulip_specific_src_changes,
    AudioInlineProcessor.is_supported_audio_url,
)
_native_media_image_callbacks = (ImageInlineProcessor.zulip_specific_src_changes,)
_native_media_callbacks = (
    maybe_add_attachment_path_id,
    is_static_or_current_realm_url,
    get_camo_url,
    camo.generate_camo_url,
    markdown.inlinepatterns.ImageInlineProcessor.handleMatch,
    getattr(_rust_markdown_upload_paths, "local_markdown_upload_path", None),
)
_native_media_url_callbacks = (urlsplit, urljoin)
_native_media_realm_callbacks = (
    Realm.host,
    Realm.subdomain,
    Realm.host_for_subdomain,
    vars(Realm)["string_id"],
)

_native_inline_handlers: dict[type[object], tuple[Callable[..., object], ...]] = {
    cls: (cls.handleMatch, cls.getCompiledRegExp, cls.type)
    for cls in (
        BacktickInlineProcessor,
        markdown.inlinepatterns.DoubleTagPattern,
        markdown.inlinepatterns.SimpleTagPattern,
        markdown.inlinepatterns.SimpleTextInlineProcessor,
        markdown.inlinepatterns.SubstituteTagInlineProcessor,
        markdown.inlinepatterns.HtmlInlineProcessor,
        UserMentionPattern,
        Tex,
        StreamTopicMessagePattern,
        StreamTopicPattern,
        StreamPattern,
        Timestamp,
        UserGroupMentionPattern,
        LinkInlineProcessor,
        AudioInlineProcessor,
        ImageInlineProcessor,
        AutoLink,
        Emoji,
        EmoticonTranslation,
        UnicodeEmoji,
    )
}

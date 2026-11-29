import posixpath
import re
import sys
import warnings
from typing import cast
from urllib.parse import urlsplit

import markdownify
from bs4 import BeautifulSoup, MarkupResemblesLocatorWarning, Tag
from typing_extensions import override

from zerver.lib.markdown import get_markdown_link_for_url, sanitize_url
from zerver.lib.native_backend import load_native_contract

_native_html_markdown = load_native_contract(
    "ZULIP_RUST_PREPARED_HTML_MARKDOWN", "PREPARED_HTML_MARKDOWN_API"
)
_render_prepared_html_image_caption = getattr(
    _native_html_markdown, "render_prepared_html_image_caption", None
)
_flatten_prepared_html_layout_tables = getattr(
    _native_html_markdown, "flatten_prepared_html_layout_tables", None
)


_native_html_markdown_document = load_native_contract(
    "ZULIP_RUST_PREPARED_HTML_MARKDOWN_DOCUMENT", "PREPARED_HTML_MARKDOWN_DOCUMENT_API"
)
_convert_prepared_html_markdown_document = getattr(
    _native_html_markdown_document, "convert_prepared_html_markdown_document", None
)


class ZulipMarkdownConverter(markdownify.MarkdownConverter):
    """HTML-to-Markdown converter adapted to Zulip's Markdown.

    Zulip doesn't inline-render external images, so images become
    `[label](src)` links instead of broken `![alt](src)`.
    """

    def convert_img(self, el: Tag, text: str, parent_tags: set[str]) -> str:
        src = el.get("src", "")
        alt = el.get("alt", "")
        # BeautifulSoup returns a list only for multi-valued attributes
        # (e.g. class), never for src or alt.
        assert isinstance(src, str)
        assert isinstance(alt, str)
        if not src:
            return alt
        url = sanitize_url(src)
        if not url:
            # Unlinkable src (e.g. data: URIs, unsafe schemes): emit just the
            # alt text rather than a bogus link.
            return alt
        if _render_prepared_html_image_caption is not None:
            return _render_prepared_html_image_caption(
                url,
                alt,
                parent_tags,
                urlsplit,
                posixpath.basename,
                re.sub,
                get_markdown_link_for_url,
            )
        label = alt or posixpath.basename(urlsplit(url).path)
        if not label:
            # No alt text, and no filename in the path to fall back on, as in
            # `<img src="https://example.com/?token=abc">`.
            return url
        if "a" in parent_tags:
            # Markdown has no nested links, so hand the label up for the
            # enclosing <a> to use as its text, with brackets stripped.
            return re.sub(r"\[|\]", "", label)
        return get_markdown_link_for_url(label, url)

    def convert_title(self, el: Tag, text: str, parent_tags: set[str]) -> str:
        return ""

    @override
    def convert_soup(self, soup: BeautifulSoup) -> str:
        if _flatten_prepared_html_layout_tables is not None:
            _flatten_prepared_html_layout_tables(soup)
            return super().convert_soup(soup)
        # Markdown tables can't nest, and their cells can't hold block
        # content. A table containing another table is page layout, so
        # convert its own rows and cells as if they were <div>s.
        for table in soup.find_all("table"):
            if table.find("table") is None:
                continue
            for part in table.find_all(["thead", "tbody", "tfoot", "tr", "th", "td"]):
                if part.find_parent("table") is table:
                    part.name = "div"
            table.name = "div"
        return super().convert_soup(soup)


def convert_html_to_markdown(
    html: str,
    *,
    converter_class: type[ZulipMarkdownConverter] = ZulipMarkdownConverter,
    use_prepared_document: bool = False,
) -> str:
    # In-tree converters can opt in after testing their overrides with the
    # prepared bridge. Arbitrary subclasses still use the Python dispatcher.
    # A bare URL is expected input here (the text/html part of an incoming
    # email), but BeautifulSoup warns about it ("looks like a URL, not markup").
    # Suppress the warning so that expected input doesn't spam our logs.
    with warnings.catch_warnings():
        warnings.simplefilter("ignore", MarkupResemblesLocatorWarning)
        if (
            _convert_prepared_html_markdown_document is not None
            and (converter_class is ZulipMarkdownConverter or use_prepared_document)
            and type(html) is str
        ):
            return cast(
                str,
                _convert_prepared_html_markdown_document(html, converter_class, sys.maxsize),
            )
        converter = converter_class(
            # Zulip's Markdown supports only ATX headings, not Setext headings.
            heading_style="ATX",
            # Zulip's Markdown has no backslash escaping; it renders "\" as a
            # literal character.
            escape_asterisks=False,
            escape_underscores=False,
            # HTML treats a newline as insignificant whitespace, but Zulip
            # renders it as a line break. Collapse source newlines to spaces.
            # <br>, <pre>, and block-level elements still produce line breaks.
            wrap=True,
            # An effectively infinite width disables column wrapping. Don't
            # use None, which also disables wrapping but skips the pass that
            # strips indentation from lines following a <br>.
            wrap_width=sys.maxsize,
        )
        markdown: str = converter.convert(html).strip()
    return markdown

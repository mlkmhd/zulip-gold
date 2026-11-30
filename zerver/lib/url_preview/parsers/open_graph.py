from typing import cast
from urllib.parse import urlsplit

from typing_extensions import override

from zerver.lib.native_backend import load_native_contract
from zerver.lib.url_preview.types import UrlEmbedData

from .base import BaseParser

_open_graph_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_OPEN_GRAPH_METADATA", "PREPARED_OPEN_GRAPH_METADATA_API"
)
_collect_prepared_open_graph_metadata = getattr(
    _open_graph_backend, "collect_prepared_open_graph_metadata", None
)


def _is_parseable_image_url(value: str) -> bool:
    try:
        # Keep urllib behavior, including support for relative image URLs.
        urlsplit(value)
    except ValueError:
        return False
    return True


class OpenGraphParser(BaseParser):
    @override
    def extract_data(self) -> UrlEmbedData:
        meta = self._soup.find_all("meta")
        if _collect_prepared_open_graph_metadata is not None:
            return cast(
                UrlEmbedData,
                _collect_prepared_open_graph_metadata(meta, UrlEmbedData, _is_parseable_image_url),
            )

        data = UrlEmbedData()

        for tag in meta:
            if not tag.has_attr("property"):
                continue
            if not tag.has_attr("content"):
                continue

            if tag["property"] == "og:title":
                data.title = tag["content"]
            elif tag["property"] == "og:description":
                data.description = tag["content"]
            elif tag["property"] == "og:image" and _is_parseable_image_url(tag["content"]):
                data.image = tag["content"]

        return data

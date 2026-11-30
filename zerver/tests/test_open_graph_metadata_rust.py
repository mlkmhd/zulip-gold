from unittest.mock import patch
from urllib.parse import urlsplit

from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.url_preview.parsers import generic, open_graph
from zerver.lib.url_preview.types import UrlEmbedData


class OpenGraphMetadataRustTest(ZulipTestCase):
    def test_prepared_metadata_preserves_last_valid_values_and_validation_order(self) -> None:
        native = open_graph._collect_prepared_open_graph_metadata
        if native is None:
            self.skipTest("Native Open Graph projector is unavailable")
        html = (
            '<meta property="og:title" content="old">'
            '<meta property="og:description" content="سلام">'
            '<meta property="og:image" content="/img/old.png">'
            '<meta name="description" content="ignored">'
            '<meta property="og:title" content="new &amp; final">'
            '<meta property="og:image" content="/img/final.png">'
            '<meta property="og:image" content="http://[">'
            '<meta property="og:title">'
        ).encode()
        for formatter in (None, native):
            with (
                patch.object(open_graph, "_collect_prepared_open_graph_metadata", formatter),
                patch.object(open_graph, "urlsplit", wraps=urlsplit) as validate,
            ):
                result = open_graph.OpenGraphParser(html, "text/html; charset=utf-8").extract_data()
            self.assertEqual(
                result,
                UrlEmbedData(title="new & final", description="سلام", image="/img/final.png"),
            )
            self.assertEqual(
                [call.args[0] for call in validate.call_args_list],
                ["/img/old.png", "/img/final.png", "http://["],
            )

    def test_generic_text_preserves_dom_precedence_and_existing_image(self) -> None:
        native = generic._collect_prepared_generic_link_text
        if native is None:
            self.skipTest("Native generic link text is unavailable")
        cases = (
            b"<p>first</p><h1>heading</h1><img src='/cover.png'><p>later</p>",
            b"<title>title</title><h1>heading</h1><meta name='description' content='meta'>",
            b"<title></title><h1></h1><p></p><p>not first</p>",
            b"<p>first</p><h1>heading</h1><meta name='description' content=''><p>later</p>",
        )
        for html in cases:
            with patch.object(generic, "_collect_prepared_generic_link_text", None):
                expected = generic.GenericParser(html, "text/html").extract_data()
            with patch.object(
                generic, "_collect_prepared_generic_link_text", wraps=native
            ) as formatter:
                actual = generic.GenericParser(html, "text/html").extract_data()
            formatter.assert_called_once()
            self.assertEqual(actual, expected)

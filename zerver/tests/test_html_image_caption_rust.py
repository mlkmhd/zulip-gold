import sys
from unittest import TestCase, mock, skipIf
from unittest.mock import patch

from typing_extensions import override

from zerver.data_import.microsoft_teams_message_conversion import (
    MicrosoftTeamsToZulipMarkdownConverter,
    convert_microsoft_teams_html_to_markdown,
)
from zerver.lib.markdown import from_html as app


class HtmlImageCaptionRustTest(TestCase):
    def test_sanitizer_stays_in_front_of_the_native_caption(self) -> None:
        with patch.object(app, "_render_prepared_html_image_caption") as render:
            self.assertEqual(
                app.convert_html_to_markdown('<img src="data:bad" alt="[label]">'), "[label]"
            )
        render.assert_not_called()

    def test_prepared_caption_preserves_nested_link_and_fallback(self) -> None:
        html = (
            '<a href="https://example.test"><img src="https://example.test/img.png" alt="[ش]"></a>'
        )
        with patch.object(app, "_render_prepared_html_image_caption", None):
            expected = app.convert_html_to_markdown(html)
        self.assertEqual(app.convert_html_to_markdown(html), expected)
        self.assertIn("[ش]", expected)


class HtmlDocumentBridgeTest(TestCase):
    def test_stock_document_and_subclass_paths(self) -> None:
        class CustomConverter(app.ZulipMarkdownConverter):
            @override
            def convert(self, html: str) -> str:
                return f" {html} "

        with mock.patch.object(
            app, "_convert_prepared_html_markdown_document", return_value="native"
        ) as bridge:
            self.assertEqual(app.convert_html_to_markdown("<p>text</p>"), "native")
            bridge.assert_called_once()
            bridge.reset_mock()
            self.assertEqual(
                app.convert_html_to_markdown("text", converter_class=CustomConverter), "text"
            )
            bridge.assert_not_called()

    def test_teams_document_opts_in_without_changing_subclass_inputs(self) -> None:
        with mock.patch.object(
            app, "_convert_prepared_html_markdown_document", return_value="native"
        ) as bridge:
            self.assertEqual(convert_microsoft_teams_html_to_markdown("<p>text</p>"), "native")
            bridge.assert_called_once_with(
                "<p>text</p>", MicrosoftTeamsToZulipMarkdownConverter, sys.maxsize
            )
            bridge.reset_mock()

            class HtmlText(str):
                __slots__ = ()

            self.assertEqual(
                convert_microsoft_teams_html_to_markdown(HtmlText("<p>text</p>")), "text"
            )
            bridge.assert_not_called()

    @skipIf(app._convert_prepared_html_markdown_document is None, "No prepared document ABI")
    def test_prepared_document_strips_exact_python_whitespace(self) -> None:
        bridge = app._convert_prepared_html_markdown_document
        assert bridge is not None
        spaces = "".join(chr(cp) for cp in range(sys.maxunicode + 1) if chr(cp).isspace())
        for rendered in (
            "",
            "unchanged ☀",
            spaces,
            f"{spaces}فارسی{spaces}",
            f"{spaces}{chr(0xD800)}{chr(0xDFFF)}{spaces}",
            f"{spaces}a{spaces}b{spaces}",
            f"{spaces}{chr(0x200B)}{spaces}",
        ):
            wrapped = mock.Mock()
            wrapped.convert.return_value = rendered
            factory = mock.Mock(return_value=wrapped)
            actual = bridge("source", factory, sys.maxsize)
            self.assertEqual(actual, rendered.strip())
            if rendered == rendered.strip():
                self.assertIs(actual, rendered)
            wrapped.convert.assert_called_once_with("source")

        class CustomResult(str):
            __slots__ = ()

            @override
            def strip(self, chars: str | None = None, /) -> str:
                return "custom trim"

        wrapped = mock.Mock()
        wrapped.convert.return_value = CustomResult(" keep callback ")
        self.assertEqual(
            bridge("source", mock.Mock(return_value=wrapped), sys.maxsize), "custom trim"
        )

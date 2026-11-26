from unittest import TestCase
from unittest.mock import patch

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

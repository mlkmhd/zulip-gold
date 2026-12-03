from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.airbrake import view as airbrake_view
from zerver.webhooks.errbit import view


class ErrbitDisplayRustTest(TestCase):
    def test_notice_uses_the_same_text_as_airbrake(self) -> None:
        for message in ("آزمایش", "", '"a"\n', "\ud800"):
            data = {
                "error_class": "Error",
                "error_url": "https://example.com/problem",
                "error_message": message,
            }
            with self.subTest(message=message):
                with patch.object(view, "_render_prepared_errbit", None):
                    reference = view._render_notice(data)
                self.assertEqual(view._render_notice(data), reference)
                self.assertEqual(view._render_notice(data), airbrake_view._render_notice(data))

from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.airbrake import view


class AirbrakeDisplayRustTest(TestCase):
    def test_notice_keeps_original_quoting_and_unicode(self) -> None:
        for message in ("", 'خطا "جزئیات"\nline', "\ud800"):
            data = {
                "error_class": "Error",
                "error_url": "https://example.com/error",
                "error_message": message,
            }
            with self.subTest(message=message):
                with patch.object(view, "_render_prepared_airbrake", None):
                    reference = view._render_notice(data)
                self.assertEqual(view._render_notice(data), reference)

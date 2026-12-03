from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.freshping import view


class FreshpingDisplayRustTest(TestCase):
    def test_notice_keeps_original_text_and_wide_error_numbers(self) -> None:
        for host in ("https://example.com/خانه", "", "invalid\ud800"):
            for code in (None, 503, 0, 2**100):
                with self.subTest(host=host, code=code):
                    with patch.object(view, "_render_prepared_freshping", None):
                        reference = view._render_notice(host, code)
                    self.assertEqual(view._render_notice(host, code), reference)

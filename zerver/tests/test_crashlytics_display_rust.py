from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.crashlytics import view


class CrashlyticsDisplayRustTest(TestCase):
    def test_issue_display_preserves_wide_numbers_and_original_text(self) -> None:
        for kind in ("topic", "body"):
            for value in ("", "آزمایش", "\ud800"):
                with self.subTest(kind=kind, value=value):
                    with patch.object(view, "_render_prepared_crashlytics", None):
                        reference = view._render_issue(kind, 2**100, value)
                    self.assertEqual(view._render_issue(kind, 2**100, value), reference)

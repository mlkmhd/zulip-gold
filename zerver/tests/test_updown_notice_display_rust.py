from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.updown import view


class UpdownNoticeDisplayRustTest(TestCase):
    def test_outage_and_recovery_keep_optional_values(self) -> None:
        for error in (None, "", "آزمایش", "\ud800"):
            with self.subTest(error=error):
                with patch.object(view, "_rust_render_updown_outage", None):
                    reference = view._render_outage(error, "<time:2026-01-01T00:00:00Z>")
                self.assertEqual(
                    view._render_outage(error, "<time:2026-01-01T00:00:00Z>"), reference
                )
        for recovered in (False, True):
            for duration in ("", "2 minutes", "\ud800"):
                with self.subTest(recovered=recovered, duration=duration):
                    with patch.object(view, "_rust_render_updown_recovery", None):
                        reference = view._render_recovery(recovered, duration)
                    self.assertEqual(view._render_recovery(recovered, duration), reference)

from unittest import TestCase
from unittest.mock import Mock, patch

from zerver.lib import reminders


class ReminderBodyOrchestrationRustTest(TestCase):
    def test_default_body_dispatch_never_reads_quote_for_a_widget_or_legacy(self) -> None:
        native = reminders._render_prepared_reminder_widget_or_quote
        if native is None:
            self.skipTest("requires the current native reminder body orchestrator")
        quote = Mock(return_value=("hello", 100))
        with patch.object(
            reminders, "_render_prepared_reminder_widget_or_quote", wraps=native
        ) as render:
            self.assertEqual(reminders._try_render_reminder_body("a", "b", "", True, quote), "ab")
            self.assertIsNone(reminders._try_render_reminder_body("a", "b", None, False, quote))
            quote.assert_not_called()
            self.assertEqual(
                reminders._try_render_reminder_body("a", "b", None, True, quote),
                "ab\n```quote\nhello\n```",
            )
            quote.assert_called_once_with()
        self.assertEqual(render.call_count, 3)

    def test_body_preserves_old_callback_and_failure_order(self) -> None:
        backend = Mock()
        backend.format_prepared_reminder_body.return_value = "result"
        quote = Mock(side_effect=ValueError("quote"))
        with patch.object(reminders, "_rust_prepared_reminder_body", backend):
            self.assertEqual(
                reminders._try_render_reminder_body("a", "b", "poll", True, quote), "result"
            )
            backend.format_prepared_reminder_body.assert_called_once_with("a", "b", None)
            with self.assertRaisesRegex(ValueError, "quote"):
                reminders._try_render_reminder_body("a", "b", None, True, quote)
            self.assertEqual(backend.format_prepared_reminder_body.call_count, 1)

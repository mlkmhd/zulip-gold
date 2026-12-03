from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.sentry import view


class SentryDisplayRustTest(TestCase):
    def test_traceback_keeps_blank_lines_and_original_indentation(self) -> None:
        for lines in (None, [], ["", "  کد", "line\nnext", ""], ["\ud800"]):
            with self.subTest(lines=lines):
                with patch.object(view, "_render_prepared_sentry_traceback", None):
                    reference = view.convert_lines_to_traceback_string(lines)
                self.assertEqual(view.convert_lines_to_traceback_string(lines), reference)

    def test_prepared_issue_preserves_unknown_severity_and_outer_newlines(self) -> None:
        base = {
            "title": "خطا",
            "level": "other",
            "global_time": "<time:2026-01-01T00:00:00Z>",
            "assignee": "مهندس",
            "actor": "A",
        }
        for action in ("created", "resolved", "assigned", "ignored"):
            for emoji in ("", ":red_circle:"):
                with self.subTest(action=action, emoji=emoji):
                    context = dict(base, severity_emoji=emoji)
                    with patch.object(view, "_render_prepared_sentry_issue", None):
                        reference = view._render_issue(action, context)
                    self.assertEqual(view._render_issue(action, context), reference)

from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.travis import view


class TravisDisplayRustTest(TestCase):
    def test_prepared_build_notice_preserves_trigger_and_markdown(self) -> None:
        for event, message in (
            ("pull_request", "اصلاح"),
            ("api", ""),
            ("cron", "(no commit message)"),
            ("push", "unsupported\ud800"),
        ):
            with self.subTest(event=event):
                fields = (
                    "001",
                    "https://example.test",
                    "passed",
                    ":check:",
                    message,
                    "",
                    "نام",
                    event,
                )
                with patch.object(view, "_render_prepared_travis", None):
                    reference = view._render_build(*fields)
                actual = view._render_build(*fields)
                self.assertEqual(actual, reference)
                self.assertEqual("(triggered by " in actual, event in {"api", "cron"})

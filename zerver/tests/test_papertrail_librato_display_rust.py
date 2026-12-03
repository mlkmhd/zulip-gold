from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.librato import view as librato
from zerver.webhooks.papertrail import view as papertrail


class PreparedSearchQuotesAndMetricsRustTest(TestCase):
    def test_papertrail_matches_and_event(self) -> None:
        for message in ("", "آزمایش\nنمونه\n", "\ud800"):
            values = ("timestamp", "source", "query", message)
            with self.subTest(message=message):
                with patch.object(papertrail, "_render_prepared_papertrail", None):
                    reference = papertrail._render_event(*values)
                if callable(papertrail._render_prepared_papertrail) and message != "\ud800":
                    self.assertEqual(
                        papertrail._render_prepared_papertrail("event", *values), reference
                    )
                self.assertEqual(papertrail._render_event(*values), reference)
        with patch.object(papertrail, "_render_prepared_papertrail", None):
            reference = papertrail._render_matches("آزمایش", "https://example.test", "12")
        self.assertEqual(
            papertrail._render_matches("آزمایش", "https://example.test", "12"), reference
        )

    def test_librato_cleared_and_snapshot(self) -> None:
        for title in ("", "آزمایش\n", "\ud800"):
            values = ("someone", "https://example.test", title)
            with self.subTest(title=title):
                with patch.object(librato, "_render_prepared_librato", None):
                    reference = librato._render_snapshot(*values)
                if callable(librato._render_prepared_librato) and title != "\ud800":
                    self.assertEqual(
                        librato._render_prepared_librato("snapshot", *values), reference
                    )
                self.assertEqual(librato._render_snapshot(*values), reference)
        with patch.object(librato, "_render_prepared_librato", None):
            reference = librato._render_clear("https://example.test", "timestamp")
        self.assertEqual(librato._render_clear("https://example.test", "timestamp"), reference)

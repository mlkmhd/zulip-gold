from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.raygun import view


class RaygunDisplayRustTest(TestCase):
    def test_notice_chunks_preserve_empty_message_and_wide_counters(self) -> None:
        for kind, fields in (
            ("stats", (2**100, -(2**100))),
            ("time", ("<time:2026-01-01T00:00:00Z>", "")),
            ("message", ("",)),
            ("message", ("متن\ud800\n",)),
            ("app", ("نرم‌افزار", "https://example.com/app")),
        ):
            with self.subTest(kind=kind, fields=fields):
                with patch.object(view, "_render_prepared_raygun", None):
                    reference = view._render_chunk(kind, *fields)
                self.assertEqual(view._render_chunk(kind, *fields), reference)
        self.assertEqual(view._render_chunk("message", ""), "")

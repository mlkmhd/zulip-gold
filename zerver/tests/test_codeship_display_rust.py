from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.codeship import view


class CodeshipDisplayRustTest(TestCase):
    def test_build_notice_matches_python(self) -> None:
        for status in ("testing", "error", "success", "queued", "", "🚀", "\ud800"):
            with self.subTest(status=status):
                args = ("https://example.com/build/1", "مریم", "feature/{name}", status)
                with patch.object(view, "_render_prepared_codeship", None):
                    reference = view._render_build_notice(*args)
                self.assertEqual(view._render_build_notice(*args), reference)
        self.assertEqual(
            view._render_build_notice("https://example.com/build/1", "Maryam", "main", "queued"),
            "[Build](https://example.com/build/1) triggered by Maryam on main branch has queued status.",
        )

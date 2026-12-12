from unittest import TestCase
from unittest.mock import Mock, patch

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubCheckRunNoticeRustTest(TestCase):
    def test_check_notice_preserves_unicode_quotes_and_links(self) -> None:
        self.assertEqual(
            view._format_check_run_notice(
                " نام\ud800 {} 🌱 ", "u_(x)", "completed", "abc", "u/commit/abc", "ok", "\u2003"
            ),
            "Check [ نام\ud800 {} 🌱 ](u_(x)) completed (ok). ([abc](u/commit/abc))",
        )

    def test_check_notice_preserves_python_trim_and_dispatch_order(self) -> None:
        native = Mock(return_value="\u2003 notice \u2003")
        with patch.object(view, "_rust_render_github_check_run", native):
            self.assertEqual(
                view._format_check_run_notice("n", "u", "s", "h", "c", "x", "e"), "notice"
            )
        native.assert_called_once_with("n", "u", "s", "h", "c", "x", "e")

    def test_check_notice_preserves_custom_python_formatting(self) -> None:
        class Label(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            view._format_check_run_notice(Label("n"), "u", "s", "h", "c", "x", ":check:"),
            ":check: Check [custom](u) s (x). ([h](c))",
        )

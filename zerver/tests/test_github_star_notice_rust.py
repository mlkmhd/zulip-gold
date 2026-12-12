from unittest import TestCase
from unittest.mock import Mock, patch

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubStarNoticeRustTest(TestCase):
    def test_star_notice_preserves_unicode_links_and_action(self) -> None:
        self.assertEqual(
            view._format_star_notice(" نام\ud800 ", "u_(x)", "unstarred", "repo {x} 🌱", "r"),
            "[ نام\ud800 ](u_(x)) unstarred the repository [repo {x} 🌱](r).",
        )

    def test_star_notice_preserves_untrimmed_output_and_dispatch_order(self) -> None:
        native = Mock(return_value=" notice ")
        with patch.object(view, "_rust_render_github_star", native):
            self.assertEqual(view._format_star_notice("a", "u", "starred", "r", "v"), " notice ")
        native.assert_called_once_with("a", "u", "starred", "r", "v")

    def test_star_notice_preserves_custom_python_formatting(self) -> None:
        class Name(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            view._format_star_notice(Name("a"), "u", "starred", "r", "v"),
            "[custom](u) starred the repository [r](v).",
        )

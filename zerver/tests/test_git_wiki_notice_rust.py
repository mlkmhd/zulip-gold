from unittest import TestCase
from unittest.mock import Mock, patch

from typing_extensions import override

from zerver.lib.webhooks import git


class GitWikiNoticeRustTest(TestCase):
    def test_github_row_preserves_text_link_and_newline(self) -> None:
        self.assertEqual(
            git.render_github_wiki_row("edited", " نام\ud800 {a} 🌱 ", "u_(x)"),
            "* edited [ نام\ud800 {a} 🌱 ](u_(x))\n",
        )
        self.assertEqual(git.render_github_wiki_row("", "", ""), "*  []()\n")

    def test_gitlab_notice_preserves_title_quotes_as_before(self) -> None:
        self.assertEqual(
            git.render_gitlab_wiki_notice("A", "updated", 'B " C', "u"),
            'A updated [wiki page "B " C"](u).',
        )

    def test_native_dispatch_and_custom_formatting(self) -> None:
        native = Mock(return_value="rendered")
        with patch.object(git, "_rust_render_gitlab_wiki_notice", native):
            self.assertEqual(git.render_gitlab_wiki_notice("a", "b", "c", "d"), "rendered")
        native.assert_called_once_with("a", "b", "c", "d")

        class Title(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            git.render_github_wiki_row("edited", Title("A"), "u"), "* edited [custom](u)\n"
        )

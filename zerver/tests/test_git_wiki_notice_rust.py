from unittest import TestCase
from unittest.mock import Mock, patch

from typing_extensions import override

from zerver.lib.webhooks import git
from zerver.webhooks.github import view as github_view


class GitWikiNoticeRustTest(TestCase):
    def test_multi_page_notice_preserves_empty_order_duplicates_and_unicode(self) -> None:
        row = ("edited", " نام\ud800 ", "u")
        self.assertEqual(git.render_github_wiki_notice("A", []), "A:\n")
        self.assertEqual(
            git.render_github_wiki_notice("A", [row, ("created", "", ""), row]),
            "A:\n* edited [ نام\ud800 ](u)\n* created []()\n* edited [ نام\ud800 ](u)",
        )

    def test_view_formats_each_custom_field_only_once(self) -> None:
        class FormatResult(str):
            __slots__ = ()

            @override
            def __format__(self, _spec: str) -> str:
                return "incorrect second formatting"

        class Title(str):
            __slots__ = ()

            @override
            def __format__(self, _spec: str) -> str:
                return FormatResult("custom title")

        helper = Mock(payload={"pages": [{"action": Mock(), "title": Mock(), "html_url": Mock()}]})
        page = helper.payload["pages"][0]
        page["action"].tame.return_value = "edited"
        page["title"].tame.return_value = Title("original")
        page["html_url"].tame.return_value = "u"
        with patch.object(github_view, "get_sender_name", return_value="A"):
            self.assertEqual(
                github_view.get_wiki_pages_body(helper), "A:\n* edited [custom title](u)"
            )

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

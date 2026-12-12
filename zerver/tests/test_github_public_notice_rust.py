from unittest import TestCase

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubPublicNoticeRustTest(TestCase):
    def test_public_notice_preserves_unicode_quotes_and_links(self) -> None:
        self.assertEqual(
            view._format_public_notice("نام\ud800", " [r] {x} 🌱 ", "u_(x)"),
            "نام\ud800 made the repository [ [r] {x} 🌱 ](u_(x)) public.",
        )

    def test_public_notice_preserves_custom_python_formatting(self) -> None:
        class Repo(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            view._format_public_notice("A", Repo("r"), "u"),
            "A made the repository [custom](u) public.",
        )

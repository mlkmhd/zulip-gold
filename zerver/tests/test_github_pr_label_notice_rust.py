from unittest import TestCase

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubPrLabelNoticeRustTest(TestCase):
    def test_label_characters_and_large_number_are_preserved(self) -> None:
        number = 2**100
        self.assertEqual(
            view._format_pr_label_notice("A", " نام\ud800 ", number, "u", False),
            f"A removed the label ` نام\ud800 ` from [PR #{number}](u).",
        )

    def test_number_with_custom_format(self) -> None:
        class Number(int):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            view._format_pr_label_notice("A", "docs", Number(1), "u", True),
            "A added the label `docs` on [PR #custom](u).",
        )

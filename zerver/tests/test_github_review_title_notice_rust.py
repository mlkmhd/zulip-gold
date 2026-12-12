from unittest import TestCase

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubReviewTitleNoticeRustTest(TestCase):
    def test_prepositions_and_empty_title(self) -> None:
        self.assertEqual(view._format_review_title(1, "", is_comment=False), "for #1 ")
        self.assertEqual(view._format_review_title(1, "", is_comment=True), "on #1 ")

    def test_preserves_unicode_and_arbitrary_precision(self) -> None:
        number = 2**100
        self.assertEqual(
            view._format_review_title(number, "نام\ud800", is_comment=False),
            f"for #{number} نام\ud800",
        )

    def test_number_with_custom_python_format(self) -> None:
        class Number(int):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(view._format_review_title(Number(1), "T", is_comment=True), "on #custom T")

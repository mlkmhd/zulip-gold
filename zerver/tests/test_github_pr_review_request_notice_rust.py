from unittest import TestCase

from zerver.webhooks.github import view


class GitHubPrReviewRequestNoticeRustTest(TestCase):
    def test_title_omitted_and_title_empty_are_distinct(self) -> None:
        self.assertEqual(
            view._format_pr_review_request_notice("A", "[T](u)", 1, None, "v", False),
            "A removed the review request for [T](u) from [PR #1](v).",
        )
        self.assertEqual(
            view._format_pr_review_request_notice("A", "[T](u)", 1, "", "v", True),
            "A requested [T](u) for a review on [PR #1 ](v).",
        )

    def test_unicode_and_large_number_are_preserved(self) -> None:
        number = 2**100
        self.assertEqual(
            view._format_pr_review_request_notice("آوا", "[T](u)", number, "نام\ud800", "v", True),
            f"آوا requested [T](u) for a review on [PR #{number} نام\ud800](v).",
        )

from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.bitbucketdatacenter import view


class BitbucketDataCenterDisplayRustTest(TestCase):
    def test_prepared_review_text_preserves_titles_unicode_and_punctuation(self) -> None:
        number = 2**80
        self.assertEqual(
            view._format_pr_review_notice(0, "نام\ud800", number, "u", ""),
            f'نام\ud800 marked [PR #{number} ](u) as "needs work".',
        )
        self.assertEqual(
            view._format_pr_review_notice(1, "A", 2, "u", None, "[雪](v)"),
            "A reassigned [PR #2](u) to [雪](v).",
        )
        self.assertEqual(
            view._format_pr_review_notice(2, "A", 2, "u", "title!"),
            "A removed all reviewers from [PR #2 title!](u)",
        )
        self.assertEqual(
            view._format_pr_review_notice(2, "A", 2, "u", "title", punctuation="."),
            "A removed all reviewers from [PR #2 title](u).",
        )

    def test_custom_review_template_is_unchanged(self) -> None:
        with patch.object(view, "PULL_REQUEST_REASSIGNED_TEMPLATE", "{assignees}: {user_name}"):
            self.assertEqual(
                view._format_pr_review_notice(1, "A", 2, "u", None, "B"),
                "B: A",
            )

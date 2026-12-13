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

    def test_prepared_repository_notices_keep_fields_and_spacing(self) -> None:
        self.assertEqual(
            view._format_fork_notice("نام\ud800", "[A](u)", "{雪}", "v"),
            "User نام\ud800(login: [A](u)) forked the repository into [{雪}](v).",
        )
        self.assertEqual(
            view._format_branch_update_notice("A", "", "終"),
            "A pushed to branch . Head is now 終.",
        )

    def test_custom_repository_notice_templates_are_unchanged(self) -> None:
        with patch.object(view, "BITBUCKET_FORK_BODY", "{fork_name}: {display_name}"):
            self.assertEqual(view._format_fork_notice("A", "B", "C", "u"), "C: A")
        with patch.object(view, "BRANCH_UPDATED_MESSAGE_TEMPLATE", "{head}: {branch_name}"):
            self.assertEqual(view._format_branch_update_notice("A", "B", "C"), "C: B")

    def test_rename_keeps_punctuation_without_cloud_line_end(self) -> None:
        self.assertEqual(
            view._format_repo_rename_notice("نام\ud800", "original", "old", "雪!"),
            "نام\ud800 changed the name of the **original** repo from **old** to **雪!**",
        )
        self.assertEqual(
            view._format_repo_rename_notice("A", "B", "B", "終。"),
            "A changed the name of the **B** repo from **B** to **終。**.",
        )
        with self.assertRaises(IndexError):
            view._format_repo_rename_notice("A", "B", "B", "")

    def test_custom_rename_template_is_unchanged(self) -> None:
        with patch.object(view, "BITBUCKET_REPO_UPDATED_CHANGED", "{old} -> {new}"):
            self.assertEqual(view._format_repo_rename_notice("A", "B", "B", "C"), "B -> C.")

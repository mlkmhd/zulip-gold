from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.bitbucket import view


class BitbucketDisplayRustTest(TestCase):
    def test_prepared_notices_preserve_unicode_and_empty_fields(self) -> None:
        self.assertEqual(
            view._format_fork_notice("نام\ud800", "{旗}", "u_(x)"),
            "نام\ud800 forked the repository into [{旗}](u_(x)).",
        )
        self.assertEqual(
            view._format_commit_status_notice("", "", "[]()", "{雪}"),
            "[System ]() changed status of []() to {雪}.",
        )

    def test_custom_templates_keep_python_formatting(self) -> None:
        with patch.object(view, "BITBUCKET_FORK_BODY", "{fork_name}: {actor}"):
            self.assertEqual(view._format_fork_notice("A", "B", "u"), "B: A")
        with patch.object(view, "BITBUCKET_COMMIT_STATUS_CHANGED_BODY", "{status}: {key}"):
            self.assertEqual(
                view._format_commit_status_notice("build", "u", "[a](v)", "done"),
                "done: build",
            )

    def test_repo_update_preserves_prepared_fields_punctuation_and_line_end(self) -> None:
        self.assertEqual(
            view._format_repo_update_row("نام\ud800", "full name", "雪", "{new}", "old"),
            "نام\ud800 changed the full name of the **雪** repo from **old** to **{new}**\n",
        )
        self.assertEqual(
            view._format_repo_update_row("A", "description", "B", "終。", None),
            "A changed the description of the **B** repo to **終。**.\n",
        )
        with self.assertRaises(IndexError):
            view._format_repo_update_row("A", "description", "B", "", None)

    def test_repo_update_keeps_custom_templates(self) -> None:
        with patch.object(view, "BITBUCKET_REPO_UPDATED_CHANGED", "{old} -> {new}"):
            self.assertEqual(view._format_repo_update_row("A", "field", "B", "y", "x"), "x -> y.\n")
        with patch.object(view, "BITBUCKET_REPO_UPDATED_ADDED", "{new}: {change}"):
            self.assertEqual(
                view._format_repo_update_row("A", "field", "B", "y", None), "y: field.\n"
            )

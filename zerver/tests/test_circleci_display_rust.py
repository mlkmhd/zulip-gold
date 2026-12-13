from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.circleci import view


class CircleCIDisplayRustTest(TestCase):
    def test_prepared_pipeline_notices_preserve_unknown_status_and_numbers(self) -> None:
        for status in (*view.outcome_to_formatted_status_map, "unknown"):
            for name, url, number, details in (
                ("یک", None, 10**120, "\nTriggered on the latest tag.\n"),
                ("workflow", "https://example.test/workflow", True, ""),
                ("surrogate\ud800", None, -1, "two\nlines"),
            ):
                with self.subTest(status=status, name=name):
                    with patch.object(view, "_render_prepared_circleci_result", None):
                        reference = view._render_pipeline_result(name, url, number, status, details)
                    self.assertEqual(
                        view._render_pipeline_result(name, url, number, status, details), reference
                    )

    def test_prepared_commit_details_preserve_branch_variants_and_newlines(self) -> None:
        quote = chr(96)
        self.assertEqual(
            view._format_commit_details(0, "sha: خبر", "u", None, "A"),
            f"\nTriggered on [{quote}sha: خبر{quote}](u) on branch {quote}None{quote} by A.\n",
        )
        self.assertEqual(
            view._format_commit_details(0, "sha: \ud800", "u", "", "A"),
            f"\nTriggered on [{quote}sha: \ud800{quote}](u) on branch {quote}{quote} by A.\n",
        )
        self.assertEqual(
            view._format_commit_details(1, "sha", "u", "雪"),
            f"\nTriggered on {quote}雪{quote}'s HEAD on [sha](u).\n",
        )
        self.assertEqual(
            view._format_commit_details(2, "", ""),
            "\nTriggered on the latest tag on []().\n",
        )

    def test_custom_commit_details_template_is_unchanged(self) -> None:
        with patch.object(view, "MANUAL_TRIGGER_INFO_TEMPLATE", "{commit_sha}: {branch_name}"):
            self.assertEqual(view._format_commit_details(1, "sha", "u", "B"), "sha: B")

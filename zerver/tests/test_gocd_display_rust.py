from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.gocd import view


class GoCDDisplayRustTest(TestCase):
    def test_prepared_jobs_keep_first_result_and_row_order(self) -> None:
        for rows in (
            [],
            [("Failed", "یک"), ("Passed", "two"), ("Failed", "یک"), ("Skipped", "")],
            [("unknown", "surrogate\ud800")],
        ):
            with self.subTest(rows=rows):
                with patch.object(view, "_group_prepared_gocd_jobs", None):
                    reference = view._format_jobs(rows)
                self.assertEqual(view._format_jobs(rows), reference)
        self.assertEqual(
            view._format_jobs([("a", "1"), ("b", "2"), ("a", "3")]),
            "- **a**: `1`, `3`\n- **b**: `2`\n",
        )

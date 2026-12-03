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

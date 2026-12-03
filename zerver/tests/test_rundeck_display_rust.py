from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.rundeck import view


class RundeckDisplayRustTest(TestCase):
    def test_prepared_execution_matches_python(self) -> None:
        base: dict[str, int | str] = {
            "job_name": "کار",
            "job_link": "https://example.com/job",
            "execution_id": 2**100,
            "execution_link": "https://example.com/execution",
            "project_name": "آزمایش",
            "status": "testing",
        }
        for status, running_long in (
            ("failed", False),
            ("succeeded", False),
            ("running", True),
            ("running", False),
            ("scheduled", False),
        ):
            with self.subTest(status=status, running_long=running_long):
                with patch.object(view, "_render_prepared_rundeck", None):
                    reference = view._render_execution(base.copy(), status, running_long)
                self.assertEqual(
                    view._render_execution(base.copy(), status, running_long), reference
                )
        with self.assertRaisesRegex(KeyError, "emoji"):
            view._render_execution(base.copy(), "unknown", False)

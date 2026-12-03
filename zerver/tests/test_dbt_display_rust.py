from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.dbt import view


class DbtDisplayRustTest(TestCase):
    def test_prepared_job_run_preserves_whitespace_and_unicode(self) -> None:
        for environment in ("آزمایش", "", "\ud800"):
            fields = {
                "job_name": "first\nsecond",
                "environment": environment,
                "run_reason": "",
                "start_time": "2026-01-01T00:00:00Z",
            }
            args = (fields, ":green_circle:", "succeeded", "deployment", "Job #1")
            with self.subTest(environment=environment):
                with patch.object(view, "_render_prepared_dbt", None):
                    reference = view._render_job_run(*args)
                self.assertEqual(view._render_job_run(*args), reference)
        with self.assertRaises(TypeError):
            view._render_job_run({"status": "duplicate"}, ":green_circle:", "", "", "")

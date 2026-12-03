from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.appveyor import view


class AppveyorDisplayRustTest(TestCase):
    def test_prepared_build_notice_preserves_lines_and_times(self) -> None:
        for message in ("رفع خطا\nline two", "", "unsupported\ud800"):
            data = {
                "project_name": "demo",
                "build_version": "01",
                "status": "succeeded",
                "build_url": "https://example.test/build",
                "commit_id": "abcd",
                "commit_message": message,
                "commit_url": "https://example.test/commit",
                "committer_name": "someone",
                "started": "<time:2026-12-03T02:00:00+00:00>",
                "finished": "<time:2026-12-03T02:01:00+00:00>",
            }
            with self.subTest(message=message):
                with patch.object(view, "_render_prepared_appveyor", None):
                    reference = view._render_build(data)
                self.assertEqual(view._render_build(data), reference)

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

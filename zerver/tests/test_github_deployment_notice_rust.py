from unittest import TestCase
from unittest.mock import Mock, patch

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubDeploymentNoticeRustTest(TestCase):
    def test_created_message_preserves_author_verbatim(self) -> None:
        self.assertEqual(
            view._format_deployment_notice(" کاربر\ud800 {a} 🌱 "),
            " کاربر\ud800 {a} 🌱  created new deployment.",
        )

    def test_status_preserves_emoji_and_existing_unicode_strip(self) -> None:
        self.assertEqual(
            view._format_deployment_status_notice("\u2003", "{new} 🌱"),
            "Deployment changed status to {new} 🌱.",
        )
        self.assertEqual(
            view._format_deployment_status_notice(":check:", " success "),
            ":check: Deployment changed status to  success .",
        )

    def test_dispatch_and_custom_string_formatting(self) -> None:
        native = Mock(return_value=" native ")
        with patch.object(view, "_rust_render_github_deployment_status", native):
            self.assertEqual(view._format_deployment_status_notice("", "ok"), "native")
        native.assert_called_once_with("", "ok")

        class Sender(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            view._format_deployment_notice(Sender("a")), "custom created new deployment."
        )

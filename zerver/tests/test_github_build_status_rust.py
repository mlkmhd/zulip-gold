from unittest import TestCase
from unittest.mock import Mock, patch

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubBuildStatusRustTest(TestCase):
    def test_pages_action_retains_quotes_braces_and_surrogates(self) -> None:
        self.assertEqual(
            view._format_pages_build_notice(" کاربر\ud800 ", "failed:\n~~~ quote\n{x} 🌱\n~~~"),
            "GitHub Pages build, triggered by  کاربر\ud800 , failed:\n~~~ quote\n{x} 🌱\n~~~.",
        )

    def test_commit_status_preserves_link_and_python_strip(self) -> None:
        self.assertEqual(
            view._format_commit_status_notice("\u2003", "abc", "u_(x)", "[ok](https://a)"),
            "[abc](u_(x)) changed its status to [ok](https://a).",
        )
        self.assertEqual(
            view._format_commit_status_notice(":check:", "", "", " state "),
            ":check: []() changed its status to  state .",
        )

    def test_dispatch_and_custom_string_formatting(self) -> None:
        native = Mock(return_value=" native ")
        with patch.object(view, "_rust_render_github_commit_status", native):
            self.assertEqual(view._format_commit_status_notice("", "abc", "u", "ok"), "native")
        native.assert_called_once_with("", "abc", "u", "ok")

        class Pusher(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            view._format_pages_build_notice(Pusher("other"), "built"),
            "GitHub Pages build, triggered by custom, built.",
        )

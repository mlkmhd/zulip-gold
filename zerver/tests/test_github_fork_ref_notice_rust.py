from unittest import TestCase
from unittest.mock import Mock, patch

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubForkRefNoticeRustTest(TestCase):
    def test_fork_preserves_link_and_lone_surrogate(self) -> None:
        self.assertEqual(
            view._format_fork_notice(" کاربر\ud800 ", " پروژه {a} 🌱 ", "u_(x)"),
            " کاربر\ud800  forked [ پروژه {a} 🌱 ](u_(x)).",
        )

    def test_ref_notices_preserve_type_action_and_whitespace(self) -> None:
        self.assertEqual(
            view._format_ref_notice("A", "created", "tag", " v2{} 🌱 "),
            "A created tag  v2{} 🌱 .",
        )
        self.assertEqual(
            view._format_ref_notice("A", "deleted", "branch", ""), "A deleted branch ."
        )

    def test_ref_dispatch_and_custom_string_formatting(self) -> None:
        native = Mock(return_value=" native ")
        with patch.object(view, "_rust_render_github_ref_event", native):
            self.assertEqual(view._format_ref_notice("u", "created", "tag", "v2"), " native")
        native.assert_called_once_with("u", "created", "tag", "v2")

        class Sender(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(view._format_fork_notice(Sender("a"), "b", "u"), "custom forked [b](u).")

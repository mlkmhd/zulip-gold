from unittest import TestCase
from unittest.mock import Mock, patch

from typing_extensions import override

from zerver.lib.webhooks import git


class GitBranchNoticeRustTest(TestCase):
    def test_creation_distinguishes_none_and_empty_url(self) -> None:
        for url, expected in (
            (None, "A created topic branch."),
            ("", "A created [topic]() branch."),
            ("https://example.test/雪", "A created [topic](https://example.test/雪) branch."),
        ):
            with self.subTest(url=url):
                self.assertEqual(git.get_create_branch_event_message("A", url, "topic"), expected)

    def test_removal_preserves_braces_surrogates_and_spaces(self) -> None:
        self.assertEqual(
            git.get_remove_branch_event_message(" کاربر\ud800 ", " {شاخه} 🌱 "),
            " کاربر\ud800  deleted branch  {شاخه} 🌱 .",
        )

    def test_custom_template_and_string_subclass_preserve_python_behavior(self) -> None:
        replacement = Mock(side_effect=AssertionError("non-default template must use Python"))
        with (
            patch.object(git, "_rust_render_prepared_git_branch_notice", replacement),
            patch.object(git, "REMOVE_BRANCH_MESSAGE_TEMPLATE", "{user_name} / {branch_name}"),
        ):
            self.assertEqual(git.get_remove_branch_event_message("A", "B"), "A / B")
        replacement.assert_not_called()

        class Branch(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            git.get_create_branch_event_message("A", None, Branch("B")), "A created custom branch."
        )

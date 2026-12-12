from unittest import TestCase

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubRepositoryEventNoticeRustTest(TestCase):
    def test_watch_and_repository_event_keep_whitespace_and_link_text(self) -> None:
        self.assertEqual(
            view._format_repository_event_notice(" کاربر\ud800 ", "starred", "r {x} 🌱", "u_(q)"),
            " کاربر\ud800  starred the repository [r {x} 🌱](u_(q)).",
        )
        self.assertEqual(
            view._format_repository_event_notice("A", "renamed", "repo", "u"),
            "A renamed the repository [repo](u).",
        )

    def test_repository_event_preserves_custom_python_formatting(self) -> None:
        class Sender(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            view._format_repository_event_notice(Sender("a"), "deleted", "r", "u"),
            "custom deleted the repository [r](u).",
        )

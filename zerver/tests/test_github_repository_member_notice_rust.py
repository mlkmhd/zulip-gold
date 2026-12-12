from unittest import TestCase

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubRepositoryMemberNoticeRustTest(TestCase):
    def test_repository_preposition_is_unchanged(self) -> None:
        self.assertEqual(
            view._format_repository_member_notice("A", "removed", "B", "u", "فورک\ud800", "v"),
            "A removed [B](u) to [فورک\ud800](v).",
        )

    def test_repository_preserves_custom_python_format(self) -> None:
        class Name(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            view._format_repository_member_notice("A", "added", "B", "u", Name("repo"), "v"),
            "A added [B](u) to [custom](v).",
        )

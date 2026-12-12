from unittest import TestCase

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubTeamVisibilityRepositoryNoticeRustTest(TestCase):
    def test_team_visibility_text(self) -> None:
        self.assertEqual(
            view._format_team_visibility_notice("  secret "),
            "Team visibility changed to `  secret `",
        )

    def test_team_repository_text(self) -> None:
        self.assertEqual(
            view._format_team_repository_notice("مخزن {x} 🌱", "u_(x)", "team\ud800"),
            "The repository [مخزن {x} 🌱](u_(x)) was added to team team\ud800.",
        )

    def test_repository_event_preserves_custom_python_formatting(self) -> None:
        class Label(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            view._format_team_repository_notice("repo", "u", Label("team")),
            "The repository [repo](u) was added to team custom.",
        )

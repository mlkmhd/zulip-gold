from unittest import TestCase

from zerver.webhooks.github import view


class GitHubTeamMembershipNoticeRustTest(TestCase):
    def test_removed_uses_from_and_preserves_non_ascii(self) -> None:
        self.assertEqual(
            view._format_team_membership_notice("آوا", "removed", "مهدی", "u", "تیم\ud800"),
            "آوا removed [مهدی](u) from the تیم\ud800 team.",
        )

    def test_other_verbs_remain_literal(self) -> None:
        self.assertEqual(
            view._format_team_membership_notice("A", "other", "B", "u", "team"),
            "A other [B](u) to the team team.",
        )

from unittest import TestCase
from unittest.mock import Mock, patch

from zerver.webhooks.github import view


class GitHubTeamDescriptionNameNoticeRustTest(TestCase):
    def test_team_description_text(self) -> None:
        self.assertEqual(
            view._format_team_description_notice(" کاربر\ud800 ", "~~~", "line\n{x} 🌱"),
            " کاربر\ud800  changed the team description to:\n\n~~~ quote\nline\n{x} 🌱\n~~~",
        )

    def test_team_name_text(self) -> None:
        self.assertEqual(
            view._format_team_name_notice(" A ", " جدید "),
            "Team ` A ` was renamed to ` جدید `.",
        )

    def test_description_keeps_native_output_verbatim(self) -> None:
        native = Mock(return_value=" notice ")
        with patch.object(view, "_rust_render_github_team_description", native):
            self.assertEqual(view._format_team_description_notice("A", "~~~", "text"), " notice ")
        native.assert_called_once_with("A", "~~~", "text")

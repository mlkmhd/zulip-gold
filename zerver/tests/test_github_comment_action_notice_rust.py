from unittest import TestCase

from zerver.webhooks.github import view


class GitHubCommentActionNoticeRustTest(TestCase):
    def test_created_preserves_link_fragment(self) -> None:
        self.assertEqual(
            view._format_comment_action("created", "u#نکته\ud800"),
            "[commented](u#نکته\ud800) on",
        )

    def test_other_verbs_remain_literal(self) -> None:
        for action in ("edited", "deleted", "other"):
            with self.subTest(action=action):
                self.assertEqual(
                    view._format_comment_action(action, "u"), f"{action} a [comment](u) on"
                )

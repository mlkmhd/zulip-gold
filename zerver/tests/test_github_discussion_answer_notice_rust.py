from unittest import TestCase
from unittest.mock import MagicMock, Mock, call, patch

from zerver.webhooks.github import view


class GitHubDiscussionAnswerNoticeRustTest(TestCase):
    def test_answered_reads_both_fences_in_original_order(self) -> None:
        context = MagicMock(spec=view.LazyContext)
        number = 2**100
        context.__getitem__.side_effect = ["A", number, "u", "~~~~", "پاسخ\ud800\n```", "~~~~~"]
        with (
            patch.object(view, "get_discussion_action", return_value="answered"),
            patch.object(view, "LazyContext", return_value=context),
        ):
            self.assertEqual(
                view.get_discussion_body(
                    Mock(spec=view.Helper, payload=None, concise_edit_format=False)
                ),
                f"A marked [comment #{number}](u) as the answer:\n\n"
                "~~~~ quote\nپاسخ\ud800\n```\n~~~~~",
            )
        self.assertEqual(
            context.__getitem__.call_args_list,
            [
                call(key)
                for key in (
                    "sender",
                    "comment_id",
                    "answer_url",
                    "answer_body_fence",
                    "answer_body",
                    "answer_body_fence",
                )
            ],
        )

    def test_unanswered_does_not_read_the_answer_body(self) -> None:
        context = MagicMock(spec=view.LazyContext)
        values = {"sender": "A", "comment_id": 25, "answer_url": "u"}
        context.__getitem__.side_effect = values.__getitem__
        with (
            patch.object(view, "get_discussion_action", return_value="unanswered"),
            patch.object(view, "LazyContext", return_value=context),
        ):
            self.assertEqual(
                view.get_discussion_body(
                    Mock(spec=view.Helper, payload=None, concise_edit_format=False)
                ),
                "A marked [comment #25](u) as not the answer.",
            )
        self.assertEqual(context.__getitem__.call_args_list, [call(key) for key in values])

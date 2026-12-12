from unittest import TestCase
from unittest.mock import MagicMock, Mock, call, patch

from zerver.webhooks.github import view


class GitHubDiscussionStateNoticeRustTest(TestCase):
    def test_reads_each_reason_in_original_order(self) -> None:
        for action, reason_key, reason, suffix in (
            ("locked", "locked_reason", "", ""),
            ("locked", "locked_reason", " as offtopic", " as offtopic"),
            ("closed", "closed_reason", "انجام\ud800", " as انجام\ud800"),
        ):
            with self.subTest(action=action, reason=reason):
                context = MagicMock(spec=view.LazyContext)
                number = 2**100
                values = {
                    "sender": "A",
                    "action": action,
                    "discussion_number": number,
                    "configured_title": " ",
                    "url": "u",
                    reason_key: reason,
                }
                context.__getitem__.side_effect = values.__getitem__
                with (
                    patch.object(view, "get_discussion_action", return_value=action),
                    patch.object(view, "LazyContext", return_value=context),
                ):
                    self.assertEqual(
                        view.get_discussion_body(
                            Mock(spec=view.Helper, payload=None, concise_edit_format=False)
                        ),
                        f"A {action} [discussion #{number} ](u){suffix}.",
                    )
                self.assertEqual(context.__getitem__.call_args_list, [call(key) for key in values])

    def test_custom_template_keeps_lazy_lookup(self) -> None:
        context = MagicMock(spec=view.LazyContext)
        context.__getitem__.side_effect = {"sender": "A"}.__getitem__
        with (
            patch.object(view, "get_discussion_action", return_value="locked"),
            patch.object(view, "LazyContext", return_value=context),
            patch.dict(view.DISCUSSION_TEMPLATES, {"locked": "Only {sender}"}),
        ):
            self.assertEqual(
                view.get_discussion_body(
                    Mock(spec=view.Helper, payload=None, concise_edit_format=False)
                ),
                "Only A",
            )
        context.__getitem__.assert_called_once_with("sender")

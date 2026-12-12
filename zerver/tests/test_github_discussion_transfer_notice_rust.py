from unittest import TestCase
from unittest.mock import MagicMock, Mock, call, patch

from zerver.webhooks.github import view


class GitHubDiscussionTransferNoticeRustTest(TestCase):
    def test_prepared_transfer_preserves_template_order(self) -> None:
        context = MagicMock(spec=view.LazyContext)
        number = 2**100
        values = {
            "sender": "A",
            "action": "transferred",
            "discussion_number": number,
            "configured_title": " نام\ud800",
            "repository_name": "مبدأ",
            "new_repository_name": "مقصد",
            "new_discussion_number": number + 1,
            "url": "https://example.test/discussion?q=1#notes",
        }
        context.__getitem__.side_effect = values.__getitem__
        with (
            patch.object(view, "get_discussion_action", return_value="transferred"),
            patch.object(view, "LazyContext", return_value=context),
        ):
            self.assertEqual(
                view.get_discussion_body(
                    Mock(spec=view.Helper, payload=None, concise_edit_format=False)
                ),
                f"A transferred discussion #{number} نام\ud800 from مبدأ to مقصد as "
                f"[discussion #{number + 1}](https://example.test/discussion?q=1#notes).",
            )
        self.assertEqual(context.__getitem__.call_args_list, [call(key) for key in values])

    def test_custom_template_keeps_lazy_lookup(self) -> None:
        context = MagicMock(spec=view.LazyContext)
        context.__getitem__.side_effect = {"sender": "A"}.__getitem__
        with (
            patch.object(view, "get_discussion_action", return_value="transferred"),
            patch.object(view, "LazyContext", return_value=context),
            patch.dict(view.DISCUSSION_TEMPLATES, {"transferred": "Only {sender}"}),
        ):
            self.assertEqual(
                view.get_discussion_body(
                    Mock(spec=view.Helper, payload=None, concise_edit_format=False)
                ),
                "Only A",
            )
        context.__getitem__.assert_called_once_with("sender")

from unittest import TestCase
from unittest.mock import MagicMock, Mock, call, patch

from zerver.webhooks.github import view


class GitHubDiscussionLabelNoticeRustTest(TestCase):
    def test_reads_only_the_template_fields_in_order(self) -> None:
        context = MagicMock(spec=view.LazyContext)
        number = 2**100
        values = {
            "sender": "A",
            "label": "نام\ud800",
            "discussion_number": number,
            "configured_title": " ",
            "url": "u",
        }
        context.__getitem__.side_effect = values.__getitem__
        with (
            patch.object(view, "get_discussion_action", return_value="unlabeled"),
            patch.object(view, "LazyContext", return_value=context),
        ):
            self.assertEqual(
                view.get_discussion_body(
                    Mock(spec=view.Helper, payload=None, concise_edit_format=False)
                ),
                f"A removed the نام\ud800 label from [discussion #{number} ](u).",
            )
        self.assertEqual(context.__getitem__.call_args_list, [call(key) for key in values])

    def test_custom_template_keeps_lazy_lookup(self) -> None:
        context = MagicMock(spec=view.LazyContext)
        context.__getitem__.side_effect = {"label": "example"}.__getitem__
        with (
            patch.object(view, "get_discussion_action", return_value="labeled"),
            patch.object(view, "LazyContext", return_value=context),
            patch.dict(view.DISCUSSION_TEMPLATES, {"labeled": "Only {label}"}),
        ):
            self.assertEqual(
                view.get_discussion_body(
                    Mock(spec=view.Helper, payload=None, concise_edit_format=False)
                ),
                "Only example",
            )
        context.__getitem__.assert_called_once_with("label")

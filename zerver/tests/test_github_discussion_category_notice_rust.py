from unittest import TestCase
from unittest.mock import MagicMock, Mock, call, patch

from zerver.webhooks.github import view


class GitHubDiscussionCategoryNoticeRustTest(TestCase):
    def test_reads_fields_in_order_and_preserves_title_spacing(self) -> None:
        context = MagicMock(spec=view.LazyContext)
        values = {
            "sender": "A",
            "discussion_number": 2,
            "configured_title": "  نام\ud800",
            "url": "u",
            "old_category": "old",
            "category": "جدید",
        }
        context.__getitem__.side_effect = values.__getitem__
        with (
            patch.object(view, "get_discussion_action", return_value="category_changed"),
            patch.object(view, "LazyContext", return_value=context),
        ):
            self.assertEqual(
                view.get_discussion_body(
                    Mock(spec=view.Helper, payload=None, concise_edit_format=False)
                ),
                "A changed the category of [discussion #2  نام\ud800](u) from old to جدید.",
            )
        self.assertEqual(context.__getitem__.call_args_list, [call(key) for key in values])

    def test_non_migrated_template_keeps_lazy_lookup(self) -> None:
        context = MagicMock(spec=view.LazyContext)
        context.__getitem__.side_effect = {"sender": "A"}.__getitem__
        with (
            patch.object(view, "get_discussion_action", return_value="deleted"),
            patch.object(view, "LazyContext", return_value=context),
            patch.dict(view.DISCUSSION_TEMPLATES, {"deleted": "Only {sender}"}),
        ):
            self.assertEqual(
                view.get_discussion_body(
                    Mock(spec=view.Helper, payload=None, concise_edit_format=False)
                ),
                "Only A",
            )
        context.__getitem__.assert_called_once_with("sender")

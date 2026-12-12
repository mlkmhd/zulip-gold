from unittest import TestCase
from unittest.mock import MagicMock, Mock, call, patch

from zerver.webhooks.github import view


class GitHubDiscussionSimpleNoticeRustTest(TestCase):
    def test_reads_url_only_for_linked_templates(self) -> None:
        for action, verb, suffix in (
            ("generic_action", "reopened", "]()"),
            ("deleted", "deleted", ""),
        ):
            with self.subTest(action=action):
                context = MagicMock(spec=view.LazyContext)
                number = 2**100
                values = {
                    "sender": "A",
                    "action": verb,
                    "discussion_number": number,
                    "configured_title": " نام\ud800",
                }
                if action == "generic_action":
                    values["url"] = ""
                context.__getitem__.side_effect = values.__getitem__
                with (
                    patch.object(view, "get_discussion_action", return_value=action),
                    patch.object(view, "LazyContext", return_value=context),
                ):
                    left = "[" if action == "generic_action" else ""
                    self.assertEqual(
                        view.get_discussion_body(
                            Mock(spec=view.Helper, payload=None, concise_edit_format=False)
                        ),
                        f"A {verb} {left}discussion #{number} نام\ud800{suffix}.",
                    )
                self.assertEqual(context.__getitem__.call_args_list, [call(key) for key in values])

    def test_custom_template_keeps_lazy_lookup(self) -> None:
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

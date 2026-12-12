from unittest import TestCase
from unittest.mock import patch

from typing_extensions import override

from zerver.lib.webhooks import git


class GitPrEventHeaderRustTest(TestCase):
    def test_reference_preserves_assignee_large_id_and_unicode(self) -> None:
        self.assertEqual(
            git.get_pull_request_event_message(
                user_name="A",
                action="unassigned",
                assignee_updated="نام",
                type="discussion",
                number=2**100,
                url="u",
            ),
            f"A unassigned نام from [discussion #{2**100}](u).",
        )

    def test_plain_header_keeps_action_alias_without_reference(self) -> None:
        self.assertEqual(
            git.get_pull_request_event_message(
                user_name="نام\ud800",
                action="approval",
                url="u",
                number=12,
                include_topic_reference=False,
            ),
            "نام\ud800 added their approval for.",
        )

    def test_custom_template_and_string_subclass_preserve_formatting(self) -> None:
        class Sender(str):
            __slots__ = ()

            @override
            def __format__(self, _spec: str) -> str:
                return "Custom sender"

        self.assertEqual(
            git.get_pull_request_event_message(user_name=Sender("A"), action="closed", url="u"),
            "Custom sender closed [PR](u).",
        )
        with patch.object(git, "PULL_REQUEST_OR_ISSUE_MESSAGE_TEMPLATE", "{action} by {user_name}"):
            self.assertEqual(
                git.get_pull_request_event_message(user_name="A", action="closed", url="u"),
                "closed by A.",
            )

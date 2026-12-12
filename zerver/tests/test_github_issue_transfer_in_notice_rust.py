from unittest import TestCase

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubIssueTransferInNoticeRustTest(TestCase):
    def test_notice_preserves_unicode_and_links(self) -> None:
        self.assertEqual(
            view._format_issue_transfer_in_notice(3, "v", " نام\ud800 ", "older", 2, "u"),
            "[Issue #3  نام\ud800 ](v) was transferred from [older#2](u).",
        )

    def test_notice_preserves_large_ids_and_custom_formatting(self) -> None:
        class Huge(int):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        huge = 2**100
        self.assertEqual(
            view._format_issue_transfer_in_notice(Huge(3), "v", "title", "r", huge, "u"),
            f"[Issue #custom title](v) was transferred from [r#{huge}](u).",
        )

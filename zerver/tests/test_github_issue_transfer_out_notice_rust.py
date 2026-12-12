from unittest import TestCase

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubIssueTransferOutNoticeRustTest(TestCase):
    def test_notice_preserves_unicode_and_links(self) -> None:
        self.assertEqual(
            view._format_issue_transfer_out_notice("A", 2, "u", " نام\ud800 ", "other", 3, "v"),
            "A transferred [issue #2  نام\ud800 ](u) to [other/#3](v).",
        )

    def test_notice_preserves_large_ids_and_custom_formatting(self) -> None:
        class Huge(int):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        huge = 2**100
        self.assertEqual(
            view._format_issue_transfer_out_notice("A", Huge(2), "u", "title", "r", huge, "v"),
            f"A transferred [issue #custom title](u) to [r/#{huge}](v).",
        )

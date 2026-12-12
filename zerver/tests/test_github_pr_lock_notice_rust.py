from unittest import TestCase

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubPrLockNoticeRustTest(TestCase):
    def test_locked_notice_preserves_missing_reason_and_large_number(self) -> None:
        number = 2**100
        self.assertEqual(
            view._format_pr_lock_notice(" نام\ud800 ", number, "u_(q)", None, False),
            f" نام\ud800  has locked [PR #{number}](u_(q)) as None "
            "and limited conversation to collaborators.",
        )

    def test_unlocked_notice_does_not_format_unused_reason(self) -> None:
        class UnusedReason(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                raise AssertionError("an unlocked notice never formats the reason")

        self.assertEqual(
            view._format_pr_lock_notice("A", 2, "u", UnusedReason("unused"), True),
            "A has unlocked [PR #2](u).",
        )

    def test_locked_notice_preserves_custom_number_format(self) -> None:
        class Number(int):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            view._format_pr_lock_notice("A", Number(2), "u", "resolved", False),
            "A has locked [PR #custom](u) as resolved and limited conversation to collaborators.",
        )

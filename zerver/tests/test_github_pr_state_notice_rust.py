from unittest import TestCase
from unittest.mock import Mock, patch

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubPrStateNoticeRustTest(TestCase):
    def test_auto_merge_notice_preserves_unicode_and_links(self) -> None:
        self.assertEqual(
            view._format_pr_state_notice(" نام\ud800 ", 8, "u_(x)", "disabled"),
            " نام\ud800  has disabled auto merge for [PR #8](u_(x)).",
        )
        self.assertEqual(
            view._format_pr_state_notice("A", 8, "u", "enabled"),
            "A has enabled auto merge for [PR #8](u).",
        )

    def test_ready_for_review_uses_expected_dispatch(self) -> None:
        native = Mock(return_value=" notice ")
        with patch.object(view, "_rust_render_github_pr_state", native):
            self.assertEqual(view._format_pr_state_notice("A", 2, "u", "ready"), " notice ")
        native.assert_called_once_with("A", 2, "u", "ready")

    def test_ready_for_review_preserves_custom_number(self) -> None:
        class Number(int):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            view._format_pr_state_notice("A", Number(2), "u", "ready"),
            "A has marked [PR #custom](u) as ready for review.",
        )

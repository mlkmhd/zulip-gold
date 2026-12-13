from unittest import TestCase

from zerver.webhooks.gogs import view


class GogsDisplayRustTest(TestCase):
    def test_prepared_action_keeps_all_names_and_spacing(self) -> None:
        self.assertEqual(view._format_issue_comment_action("created", ""), "[commented]() on")
        self.assertEqual(
            view._format_issue_comment_action("نام\ud800", "u_(x)"),
            "نام\ud800 a [comment](u_(x)) on",
        )
        self.assertEqual(view._format_issue_comment_action("", "u"), " a [comment](u) on")

    def test_item_urls_keep_slashes_and_python_number_formatting(self) -> None:
        number = 2**80
        self.assertEqual(view.get_issue_url("u/", number), f"u//issues/{number}")
        self.assertEqual(view.get_pr_url("雪\ud800", -2), "雪\ud800/pulls/-2")
        self.assertEqual(view.get_pr_url("u", True), "u/pulls/True")

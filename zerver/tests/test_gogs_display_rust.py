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

    def test_push_ref_keeps_existing_global_replacement(self) -> None:
        self.assertEqual(
            view._format_push_branch("refs/heads/雪/refs/heads/نام\ud800"), "雪/نام\ud800"
        )
        self.assertEqual(view._format_push_branch("refs/heads/"), "")
        self.assertEqual(view._format_push_branch("refs/tags/v1"), "refs/tags/v1")

    def test_created_branch_url_keeps_raw_ref_and_slashes(self) -> None:
        self.assertEqual(
            view._format_created_branch_url("u/", "refs/heads/雪\ud800 _(a)"),
            "u//src/refs/heads/雪\ud800 _(a)",
        )

    def test_author_word_matches_python_whitespace_and_error(self) -> None:
        for name in (" \u001c雪\u00a0خبر", "الف\u2003ب", " \ud800 A", "نام", "\u0085A\tB"):
            with self.subTest(name=name):
                self.assertEqual(view._format_first_author_word(name), name.split()[0])
        for empty in ("", " \u001c\u2003"):
            with self.assertRaises(IndexError):
                view._format_first_author_word(empty)

    def test_existing_username_does_not_read_full_name(self) -> None:
        from zerver.lib.validator import wrap_wild_value

        data = [{"author": {"username": "exact name"}, "id": "s", "url": "u", "message": "m"}]
        self.assertEqual(
            view._transform_commits_list_to_common_format(wrap_wild_value("commits", data)),
            [{"name": "exact name", "sha": "s", "url": "u", "message": "m"}],
        )

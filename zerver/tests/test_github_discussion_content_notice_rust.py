from unittest import TestCase
from unittest.mock import MagicMock, Mock, call, patch

from zerver.webhooks.github import view


class GitHubDiscussionContentNoticeRustTest(TestCase):
    def assert_notice(self, action: str, reads: list[tuple[str, str | int]], expected: str) -> None:
        context = MagicMock(spec=view.LazyContext)
        context.__getitem__.side_effect = [value for _, value in reads]
        with (
            patch.object(view, "get_discussion_action", return_value=action),
            patch.object(view, "LazyContext", return_value=context),
        ):
            self.assertEqual(
                view.get_discussion_body(
                    Mock(spec=view.Helper, payload=None, concise_edit_format=False)
                ),
                expected,
            )
        self.assertEqual(context.__getitem__.call_args_list, [call(key) for key, _ in reads])

    def test_created_preserves_unicode_and_separate_fences(self) -> None:
        self.assert_notice(
            "created",
            [
                ("sender", "A"),
                ("discussion_number", 2**100),
                ("url", "u"),
                ("category", "دسته"),
                ("body_fence", "~~~~"),
                ("title", "عنوان\ud800"),
                ("body", "one\r\ntwo"),
                ("body_fence", "~~~~~"),
            ],
            f"A created [discussion #{2**100}](u) in دسته:\n\n"
            "~~~~ quote\n### عنوان\ud800\none\r\ntwo\n~~~~~",
        )

    def test_edit_title_does_not_read_the_body(self) -> None:
        self.assert_notice(
            "edited_title",
            [
                ("sender", "A"),
                ("discussion_number", 17),
                ("configured_title", " قبلی"),
                ("url", "u"),
                ("title", "جدید"),
            ],
            "A edited the title of [discussion #17 قبلی](u):\n\n``` quote\n### جدید\n```",
        )

    def test_edit_body_uses_the_second_fence_without_reading_title(self) -> None:
        self.assert_notice(
            "edited_body",
            [
                ("sender", "A"),
                ("discussion_number", 17),
                ("configured_title", ""),
                ("url", "u"),
                ("body_fence", "~~~"),
                ("body", "```\r\n"),
                ("body_fence", "~~~~"),
            ],
            "A edited [discussion #17](u):\n\n~~~ quote\n```\r\n\n~~~~",
        )

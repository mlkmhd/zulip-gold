from unittest import TestCase
from unittest.mock import patch

from typing_extensions import override

from zerver.webhooks.gitlab import view


class GitLabPreparedDisplayRustTest(TestCase):
    def test_feature_flag_keeps_supplied_text_and_punctuation(self) -> None:
        self.assertEqual(
            view._format_feature_flag_notice("نام\ud800", "deactivated", "{旗}", "u_(x)"),
            "نام\ud800 deactivated the feature flag [{旗}](u_(x)).",
        )

    def test_emoji_keeps_empty_or_prepared_suffix(self) -> None:
        self.assertEqual(view._format_emoji_notice("A", "added", "x", ""), "A added the emoji :x:.")
        self.assertEqual(
            view._format_emoji_notice("A", "removed", "雪", " from [a comment](u)"),
            "A removed the emoji :雪: from [a comment](u).",
        )

    def test_custom_template_and_string_subclass_are_unchanged(self) -> None:
        class Name(str):
            __slots__ = ()

            @override
            def __format__(self, _spec: str) -> str:
                return "Custom"

        self.assertEqual(
            view._format_feature_flag_notice("A", "activated", Name("ignored"), "u"),
            "A activated the feature flag [Custom](u).",
        )
        with patch.object(view, "EMOJI_MESSAGE_TEMPLATE", "{emoji_text} by {user_name}"):
            self.assertEqual(view._format_emoji_notice("A", "added", "x", ""), "x by A")

from unittest import TestCase

from typing_extensions import override

from zerver.webhooks.github import view


class GitHubSponsorsNoticeRustTest(TestCase):
    def test_notice_preserves_unicode_spaces_and_punctuation(self) -> None:
        self.assertEqual(
            view._format_sponsor_notice(
                "pending_tier_change",
                "{}'s subscription will change from {} to {} on {}.",
                "آوا\ud800",
                " basic ",
                "حامی",
                "January 05, 2020",
            ),
            "آوا\ud800's subscription will change from  basic  to حامی on January 05, 2020.",
        )

    def test_notice_preserves_custom_string_formatting(self) -> None:
        class Tier(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            view._format_sponsor_notice("created", "{} subscribed for {}.", "A", Tier("tier")),
            "A subscribed for custom.",
        )

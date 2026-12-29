# ruff: noqa: INP001
"""Check that Slack reaction aliases use the existing set order and deduplication."""

import unittest
from collections import defaultdict
from typing import TypedDict

from _zulip_backend import group_slack_reaction_users


class ReactionFixture(TypedDict):
    name: str
    users: list[str]


class SlackReactionParity(unittest.TestCase):
    def test_skin_tone_aliases_are_merged_in_export_order(self) -> None:
        reactions: list[ReactionFixture] = [
            {"name": "clap::skin-tone-2", "users": ["U2", "U1", "U3"]},
            {"name": "جشن", "users": ["U2"]},
            {"name": "clap::skin-tone-4", "users": ["U3", "U4", "U1"]},
            {"name": "empty", "users": []},
        ]
        expected: dict[str, set[str]] = defaultdict(set)
        for reaction in reactions:
            expected[reaction["name"].split("::", 1)[0]].update(reaction["users"])
        actual = group_slack_reaction_users(reactions)
        assert actual is not None
        self.assertEqual(list(actual), list(expected))
        for emoji, users in expected.items():
            self.assertEqual(list(actual[emoji]), list(users))

    def test_preserves_fallback_for_unsupported_input_shapes(self) -> None:
        self.assertIsNone(group_slack_reaction_users([{"name": "clap", "users": ("U1",)}]))
        self.assertIsNone(group_slack_reaction_users([{"name": "clap"}]))

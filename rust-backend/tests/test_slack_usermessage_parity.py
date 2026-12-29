# ruff: noqa: INP001
"""Exercise the Slack import recipient plan through the Python extension."""

import unittest

from _zulip_backend import prepare_slack_usermessages


class SlackUsermessageParity(unittest.TestCase):
    def test_channel_recipients_with_inactive_subscribers_and_mentions(self) -> None:
        subscribers = {-9, 0, 2, 20}
        self.assertEqual(
            prepare_slack_usermessages(subscribers, [2, 2, 99], {-9, 2, 99}, False),
            ([(0, 1), (2, 9), (20, 1)], 1),
        )

    def test_private_messages_keep_all_subscribers(self) -> None:
        self.assertEqual(
            prepare_slack_usermessages({2**63 - 1, 0, 2}, [0], {0, 2}, True),
            ([(0, 2049 | 8), (2, 2049), (2**63 - 1, 2049)], 0),
        )
        self.assertEqual(prepare_slack_usermessages(set(), [], set(), False), ([], 0))

    def test_out_of_range_or_nonstandard_objects_use_fallback(self) -> None:
        self.assertIsNone(prepare_slack_usermessages({2**63}, [], set(), False))
        self.assertIsNone(prepare_slack_usermessages({True}, [], set(), False))
        self.assertIsNone(prepare_slack_usermessages({1}, (1,), set(), False))

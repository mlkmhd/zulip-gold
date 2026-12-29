# ruff: noqa: INP001
"""Check Slack parent selection and the cache used across message batches."""

import unittest

from _zulip_backend import prepare_slack_thread_key


class SlackThreadKeyParity(unittest.TestCase):
    def test_reply_without_parent_retains_the_parent_from_an_earlier_batch(self) -> None:
        cache = {}
        first = {"ts": "123.001", "thread_ts": "123.001", "user": "U1"}
        self.assertEqual(prepare_slack_thread_key(first, cache), "123.001-U1")
        self.assertEqual(cache, {"123.001": "U1"})
        reply = {"ts": "125.002", "thread_ts": "123.001", "user": "U2"}
        self.assertEqual(prepare_slack_thread_key(reply, cache), "123.001-U1")
        self.assertEqual(cache, {"123.001": "U1"})

    def test_explicit_parent_and_broadcast_bot(self) -> None:
        cache = {"123.001": "U1"}
        self.assertEqual(
            prepare_slack_thread_key(
                {"ts": "125", "thread_ts": "123.001", "parent_user_id": "U3"}, cache
            ),
            "123.001-U3",
        )
        self.assertEqual(
            prepare_slack_thread_key(
                {
                    "ts": "127",
                    "thread_ts": "123.001",
                    "subtype": "thread_broadcast",
                    "root": {"bot_id": "B1"},
                },
                cache,
            ),
            "123.001-B1",
        )
        self.assertEqual(cache, {"123.001": "U1"})

    def test_leaves_unknown_parent_for_the_existing_importer(self) -> None:
        cache: dict[str, str] = {}
        self.assertIsNone(prepare_slack_thread_key({"ts": "B", "thread_ts": "A"}, cache))
        self.assertEqual(cache, {})

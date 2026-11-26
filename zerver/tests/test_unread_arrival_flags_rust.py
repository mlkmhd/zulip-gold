from unittest import TestCase
from unittest.mock import Mock, call

from zerver.lib import native_unread_replay


class UnreadArrivalFlagsRustTest(TestCase):
    def test_both_mention_paths_retain_order_and_wildcard_mute_rule(self) -> None:
        apply = native_unread_replay.apply_prepared_unread_mention_flags
        if apply is None:
            self.skipTest("requires current Rust unread mention recorder")
        mentions = Mock()
        state = {"mentions": mentions, "unmuted_stream_msgs": {9}}
        apply(state, 8, ["stream_wildcard_mentioned"])
        self.assertEqual(mentions.mock_calls, [])
        apply(state, 9, ["mentioned", "topic_wildcard_mentioned"])
        self.assertEqual(mentions.mock_calls, [call.add(9), call.add(9)])

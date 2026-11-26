from unittest import TestCase
from unittest.mock import Mock

from zerver.lib import native_unread_replay
from zerver.models import UserTopic


class UnreadStreamArrivalRustTest(TestCase):
    def test_policy_callback_sees_the_already_inserted_row(self) -> None:
        apply = native_unread_replay.apply_prepared_unread_stream_arrival
        if apply is None:
            self.skipTest("requires current Rust stream unread recorder")
        row = {"stream_id": 7, "topic": "ش"}
        stream_rows: dict[int, dict[str, int | str]] = {}
        state = {
            "stream_dict": stream_rows,
            "muted_stream_ids": {7},
            "unmuted_stream_msgs": set(),
        }

        def failed_lookup() -> int:
            self.assertIs(stream_rows[12], row)
            raise ValueError("policy lookup")

        muted = UserTopic.VisibilityPolicy.MUTED
        allowed = (UserTopic.VisibilityPolicy.UNMUTED, UserTopic.VisibilityPolicy.FOLLOWED)
        with self.assertRaisesRegex(ValueError, "policy lookup"):
            apply(state, 12, 7, row, failed_lookup, muted, allowed)
        self.assertEqual(state["unmuted_stream_msgs"], set())
        lookup = Mock(return_value=UserTopic.VisibilityPolicy.FOLLOWED)
        apply(state, 12, 7, row, lookup, muted, allowed)
        lookup.assert_called_once_with()
        self.assertEqual(state["unmuted_stream_msgs"], {12})

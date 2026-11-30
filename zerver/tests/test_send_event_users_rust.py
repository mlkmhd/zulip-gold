from unittest.mock import patch

from zerver.actions import message_send
from zerver.lib.test_classes import ZulipTestCase


class SendEventUsersRustTest(ZulipTestCase):
    def test_legacy_aliases_and_groups_do_not_change_selected_recipients(self) -> None:
        ids = [14, 3, 97, 1, 42]
        groups = {14: 8, 10: 80, 1: 0}
        flags = {
            14: ["stream_wildcard_mentioned"],
            3: ["topic_wildcard_mentioned", "stream_wildcard_mentioned"],
            97: ["read", "wildcard_mentioned"],
            10: ["mentioned"],
        }
        rows = message_send._build_send_event_users(ids, flags, groups)
        self.assertEqual([row["id"] for row in rows], ids)
        self.assertEqual([row["mentioned_user_group_id"] for row in rows], [8, None, None, 0, None])
        self.assertEqual(
            [row["flags"] for row in rows],
            [
                ["stream_wildcard_mentioned", "wildcard_mentioned"],
                ["topic_wildcard_mentioned", "stream_wildcard_mentioned", "wildcard_mentioned"],
                ["read", "wildcard_mentioned"],
                [],
                [],
            ],
        )
        self.assertIs(rows[0]["flags"], flags[14])
        self.assertIsNot(rows[3]["flags"], rows[4]["flags"])
        self.assertEqual(flags[10], ["mentioned"])
        self.assertTrue(
            all(list(row) == ["id", "flags", "mentioned_user_group_id"] for row in rows)
        )

    def test_rust_uses_same_rows_after_user_selection(self) -> None:
        native = message_send._build_prepared_send_event_users
        if native is None:
            self.skipTest("Native send event user assembly is unavailable")
        with patch.object(message_send, "_build_prepared_send_event_users", None):
            expected = message_send._build_send_event_users([9, 1, 9], {9: ["read"]}, {1: 3})
        with patch.object(message_send, "_build_prepared_send_event_users", wraps=native) as build:
            actual = message_send._build_send_event_users([9, 1, 9], {9: ["read"]}, {1: 3})
            build.assert_called_once()
        self.assertEqual(actual, expected)

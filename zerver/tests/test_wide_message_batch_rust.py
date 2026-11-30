from unittest.mock import patch

from zerver.lib import message_cache
from zerver.lib.test_classes import ZulipTestCase


class WideMessageBatchRustTest(ZulipTestCase):
    def test_prepared_bytes_keep_hydration_order_and_last_duplicate(self) -> None:
        native = message_cache._build_prepared_wide_message_batch
        if native is None:
            self.skipTest("Native wide message batch assembler is unavailable")
        encoded = {
            1: b'{"id":9,"content":"first"}',
            2: b'{"id":5,"content":"second"}',
            3: b'{"id":9,"content":"last"}',
        }
        known_dm_members = {75: {2, 9}}

        def render() -> tuple[list[tuple[int, dict[str, object]]], list[str]]:
            calls: list[str] = []

            def senders(rows: list[dict[str, object]]) -> None:
                calls.append("senders")
                for row in rows:
                    row["sender_full_name"] = "سلام"

            def recipients(rows: list[dict[str, object]], context: dict[int, set[int]]) -> None:
                calls.append("recipients")
                self.assertIs(context, known_dm_members)
                self.assertEqual([row["content"] for row in rows], ["first", "second", "last"])
                self.assertTrue(all(row["sender_full_name"] == "سلام" for row in rows))
                for row in rows:
                    row["type"] = "private"

            with (
                patch.object(message_cache, "update_message_cache", return_value=encoded),
                patch.object(message_cache.MessageDict, "bulk_hydrate_sender_info", wraps=senders),
                patch.object(
                    message_cache.MessageDict, "bulk_hydrate_recipient_info", wraps=recipients
                ),
            ):
                result = message_cache.MessageDict.wide_dicts_for_new_messages(
                    [], 1, known_dm_members
                )
            return list(result.items()), calls

        with patch.object(message_cache, "_build_prepared_wide_message_batch", None):
            expected = render()
        with patch.object(
            message_cache, "_build_prepared_wide_message_batch", wraps=native
        ) as build:
            actual = render()
        build.assert_called_once()
        self.assertEqual(actual, expected)
        self.assertEqual(actual[1], ["senders", "recipients"])
        self.assertEqual([key for key, _ in actual[0]], [9, 5])
        self.assertEqual(actual[0][0][1]["content"], "last")

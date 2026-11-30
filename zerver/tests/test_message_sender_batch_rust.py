from unittest.mock import patch

from zerver.lib import message_cache
from zerver.lib.test_classes import ZulipTestCase


class MessageSenderBatchRustTest(ZulipTestCase):
    def test_uses_one_fetch_for_ready_sender_ids_and_keeps_order(self) -> None:
        native = message_cache._hydrate_prepared_message_sender_batch
        if native is None:
            self.skipTest("Native batch sender assembler is unavailable")
        source = [
            {
                "id": ident,
                "full_name": name,
                "email": f"display{ident}@example.test",
                "delivery_email": f"delivery{ident}@example.test",
                "realm__string_id": "",
                "avatar_source": "D",
                "avatar_version": 0,
                "is_mirror_dummy": False,
                "email_address_visibility": 4,
            }
            for ident, name in ((9, "اول"), (2, "دوم"))
        ]

        def render() -> tuple[list[list[tuple[str, object]]], list[int]]:
            rows = [{"sender_id": 9}, {"sender_id": 2}, {"sender_id": 9}]
            with patch.object(
                message_cache, "_get_selected_sender_rows", return_value=source
            ) as fetch:
                message_cache.MessageDict.bulk_hydrate_sender_info([])
                fetch.assert_not_called()
                message_cache.MessageDict.bulk_hydrate_sender_info(rows)
            fetch.assert_called_once()
            ids = fetch.call_args.args[0]
            self.assertEqual(set(ids), {9, 2})
            self.assert_length(ids, 2)
            return [list(row.items()) for row in rows], ids

        with patch.object(message_cache, "_hydrate_prepared_message_sender_batch", None):
            expected = render()
        with patch.object(
            message_cache, "_hydrate_prepared_message_sender_batch", wraps=native
        ) as assemble:
            actual = render()
        self.assertEqual(assemble.call_count, 2)
        self.assertEqual(actual, expected)

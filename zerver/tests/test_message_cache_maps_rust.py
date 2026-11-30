from unittest.mock import patch

from zerver.lib import message_cache
from zerver.lib.cache import to_dict_cache_key_id
from zerver.lib.test_classes import ZulipTestCase


class MessageCacheMapsRustTest(ZulipTestCase):
    def test_same_cache_bytes_last_duplicate_and_callback_order(self) -> None:
        native = message_cache._encode_prepared_message_cache_rows
        if native is None:
            self.skipTest("Native encoded message mapper is unavailable")
        rows = [
            {"id": 9, "content": "سلام 🙂"},
            {"id": 5, "content": "second"},
            {"id": 9, "content": "replacement"},
        ]
        stringify = message_cache.stringify_message_dict

        def render() -> tuple[list[tuple[int, bytes]], list[str]]:
            calls: list[str] = []

            def encode(row: dict[str, int | str]) -> bytes:
                calls.append(str(row["content"]))
                return stringify(row)

            with (
                patch.object(
                    message_cache.MessageDict, "messages_to_encoded_cache_helper", return_value=rows
                ),
                patch.object(message_cache, "stringify_message_dict", wraps=encode),
            ):
                encoded = message_cache.MessageDict.messages_to_encoded_cache([])
            return list(encoded.items()), calls

        with patch.object(message_cache, "_encode_prepared_message_cache_rows", None):
            expected = render()
        with patch.object(
            message_cache, "_encode_prepared_message_cache_rows", wraps=native
        ) as encode_rows:
            actual = render()
        encode_rows.assert_called_once()
        self.assertEqual(actual, expected)
        self.assertEqual(actual[1], ["سلام 🙂", "second", "replacement"])
        self.assertEqual([key for key, value in actual[0]], [9, 5])

    def test_remote_cache_key_mapping_uses_existing_helper(self) -> None:
        native = message_cache._index_prepared_message_cache_bytes
        if native is None:
            self.skipTest("Native cache-key mapper is unavailable")
        messages = {9: b"first", 5: b"second"}
        with patch.object(message_cache, "_index_prepared_message_cache_bytes", None):
            expected = message_cache._index_message_cache_bytes(messages)
        with (
            patch.object(message_cache, "_index_prepared_message_cache_bytes", wraps=native),
            patch.object(message_cache, "to_dict_cache_key_id", wraps=to_dict_cache_key_id) as key,
        ):
            actual = message_cache._index_message_cache_bytes(messages)
        self.assertEqual([call.args for call in key.call_args_list], [(9,), (5,)])
        self.assertEqual(list(actual.items()), list(expected.items()))

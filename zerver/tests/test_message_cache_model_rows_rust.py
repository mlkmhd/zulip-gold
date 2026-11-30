from unittest.mock import patch

from zerver.lib import message_cache
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Message


class MessageCacheModelRowsRustTest(ZulipTestCase):
    def test_prepared_objects_match_with_existing_annotations(self) -> None:
        native = message_cache._build_prepared_message_cache_model_rows
        if native is None:
            self.skipTest("Native message cache model-row builder is unavailable")
        sender = self.example_user("hamlet")
        direct = self.send_personal_message(sender, self.example_user("othello"), "سلام 🙂")
        stream = self.send_stream_message(sender, "Denmark", "in the channel", topic_name="یادداشت")
        first = Message.objects.get(id=direct)
        second = Message.objects.get(id=stream)

        def prepare() -> list[list[tuple[str, object]]]:
            result = message_cache.MessageDict.messages_to_encoded_cache_helper(
                iter((second, first)),
            )
            return [list(row.items()) for row in result]

        with patch.object(message_cache, "_build_prepared_message_cache_model_rows", None):
            expected = prepare()
        with patch.object(
            message_cache, "_build_prepared_message_cache_model_rows", wraps=native
        ) as build:
            actual = prepare()
        build.assert_called_once()
        self.assertEqual(actual, expected)
        self.assertTrue(actual)

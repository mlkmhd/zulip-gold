from typing import Any
from unittest.mock import patch

from typing_extensions import override

from zerver.lib import message_cache
from zerver.lib.message_cache import MessageDict
from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.topic import DB_TOPIC_NAME
from zerver.models import Recipient


class RawMessageFramesRustTest(ZulipTestCase):
    def row(self, recipient_type: int) -> dict[str, Any]:
        # Synthetic model values intentionally include several different field types.
        return {
            "id": 1,
            "last_edit_time": None,
            "edit_history": None,
            "content": "سلام",
            DB_TOPIC_NAME: "موضوع",
            "date_sent": 0,
            "rendered_content": "<p>سلام</p>",
            "rendered_content_version": 1,
            "sender_id": 10,
            "sender__realm_id": 7,
            "sending_client__name": "test",
            "recipient_id": 8,
            "recipient__type": recipient_type,
            "recipient__type_id": 9,
            "reactions": [{"user_profile_id": 11}],
            "submessages": [],
        }

    def test_batch_keeps_keyword_order_values_and_dict_subclass_behavior(self) -> None:
        native = message_cache._build_prepared_raw_message_frames
        if native is None:
            self.skipTest("Native raw message frames are unavailable")

        class DisplayRow(dict[str, Any]):
            @override
            def __getitem__(self, key: str) -> Any:
                if key == "sender__realm_id":
                    return 13
                return super().__getitem__(key)

        channel = self.row(Recipient.STREAM)
        direct = self.row(Recipient.DIRECT_MESSAGE_GROUP)
        direct.pop(DB_TOPIC_NAME)
        direct["rendering_realm_id"] = 0
        rows = [channel, direct, DisplayRow(channel)]
        with patch.object(MessageDict, "build_message_dict", side_effect=lambda **kw: kw):
            with patch.object(message_cache, "_build_prepared_raw_message_frames", None):
                expected = MessageDict.build_dicts_from_raw_db_rows(iter(rows))
            with patch.object(
                message_cache, "_build_prepared_raw_message_frames", wraps=native
            ) as build:
                result = MessageDict.build_dicts_from_raw_db_rows(iter(rows))
            build.assert_called_once()
        self.assertEqual([list(x.items()) for x in result], [list(x.items()) for x in expected])
        self.assertEqual([x["topic_name"] for x in result], ["موضوع", "", "موضوع"])
        self.assertEqual([x["rendering_realm_id"] for x in result], [7, 0, 13])
        self.assertIs(result[0]["reactions"], channel["reactions"])

    def test_missing_field_preserves_first_error_and_builder_count(self) -> None:
        good = self.row(Recipient.STREAM)
        bad = self.row(Recipient.STREAM)
        del bad["last_edit_time"]
        del bad["recipient_id"]
        with (
            patch.object(MessageDict, "build_message_dict", return_value={}) as build,
            self.assertRaises(KeyError) as err,
        ):
            MessageDict.build_dicts_from_raw_db_rows(iter([good, bad, good]))
        self.assertEqual(err.exception.args, ("last_edit_time",))
        build.assert_called_once()

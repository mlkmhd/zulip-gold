from typing import cast
from unittest.mock import Mock, patch

from zerver.actions import message_send
from zerver.lib.message import SendMessageRequest
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Message


class SendEventFrameRustTest(ZulipTestCase):
    def test_all_preselected_inputs_keep_their_previous_wire_shape(self) -> None:
        native = message_send._build_prepared_send_event_frame
        if native is None:
            self.skipTest("Native send event frame is unavailable")

        fields = {
            name: [index + 50, index + 1] if index % 2 else []
            for index, name in enumerate(message_send._SEND_EVENT_LIST_FIELDS)
        }
        request = cast(
            SendMessageRequest,
            Mock(
                message=Message(id=7),
                disable_external_notifications=True,
                realm=Mock(host="example.invalid"),
                **fields,
            ),
        )
        message = {"id": 7, "content": "سلام"}
        idle = {7: [6, 2]}
        with patch.object(message_send, "_build_prepared_send_event_frame", None):
            expected = message_send._build_send_event_frame(request, message, idle).model_dump()
        with patch.object(message_send, "_build_prepared_send_event_frame", wraps=native) as build:
            actual = message_send._build_send_event_frame(request, message, idle).model_dump()
            build.assert_called_once()

        self.assertEqual(actual, expected)
        self.assertEqual(actual["message"], 7)
        self.assertEqual(actual["presence_idle_user_ids"], [6, 2])
        self.assertEqual(actual["realm_host"], "example.invalid")
        self.assertTrue(actual["disable_external_notifications"])
        self.assertEqual({name: actual[name] for name in fields}, fields)

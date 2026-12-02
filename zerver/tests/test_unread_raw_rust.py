from typing import Any
from unittest.mock import patch

from zerver.lib import message
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Recipient, UserMessage, UserTopic


class UnreadRawRustTest(ZulipTestCase):
    def test_selected_rows_keep_maps_callbacks_and_truncation(self) -> None:
        native = message._assemble_raw_unread_payload
        if not callable(native):
            self.skipTest("requires the current native raw unread formatter")
        user = self.example_user("hamlet")
        rows: list[dict[str, Any]] = [
            {
                "message_id": 1,
                "recipient__type": Recipient.STREAM,
                "recipient_id": 10,
                "recipient__type_id": 30,
                "topic": "موضوع",
                "flags": int(UserMessage.flags.topic_wildcard_mentioned),
            },
            {
                "message_id": 2,
                "recipient__type": Recipient.STREAM,
                "recipient_id": 11,
                "recipient__type_id": 31,
                "topic": "",
                "flags": int(UserMessage.flags.mentioned)
                | int(UserMessage.flags.stream_wildcard_mentioned),
            },
        ]
        for message_id, recipient_id in ((3, 12), (4, 13), (5, 14), (6, 14)):
            rows.append(
                {
                    "message_id": message_id,
                    "recipient__type": Recipient.DIRECT_MESSAGE_GROUP,
                    "recipient_id": recipient_id,
                    "flags": 0,
                }
            )

        def visibility(recipient: int, topic: str) -> int:
            return (
                UserTopic.VisibilityPolicy.MUTED
                if recipient == 11
                else UserTopic.VisibilityPolicy.INHERIT
            )

        def participants(recipient: int) -> str:
            return {12: str(user.id), 13: f"{user.id},99", 14: f"{user.id},99,100"}[recipient]

        def run(renderer: object) -> tuple[object, list[object], list[object]]:
            with (
                patch.object(message, "_assemble_raw_unread_payload", renderer),
                patch.object(message, "MAX_UNREAD_MESSAGES", len(rows)),
                patch.object(message, "get_muted_stream_ids", return_value=set()),
                patch.object(message, "build_get_topic_visibility_policy") as build,
                patch.object(
                    message, "direct_message_group_users", side_effect=participants
                ) as group,
            ):
                build.return_value.side_effect = visibility
                answer = message.extract_unread_data_from_um_rows(rows, user)
                return answer, list(build.return_value.call_args_list), list(group.call_args_list)

        reference = run(None)
        with patch.object(message, "_assemble_raw_unread_payload", wraps=native) as witness:
            actual = run(witness)
        witness.assert_called_once()
        self.assertEqual(actual, reference)

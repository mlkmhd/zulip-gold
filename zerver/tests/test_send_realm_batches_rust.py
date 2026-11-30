from typing import cast
from unittest.mock import Mock, patch

from zerver.actions import message_send
from zerver.lib.message import SendMessageRequest
from zerver.lib.message_cache import MessageDict
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Message


class SendRealmBatchesRustTest(ZulipTestCase):
    def test_existing_order_and_recipient_map_survive_batching(self) -> None:
        native = message_send._build_prepared_send_realm_batches
        if native is None:
            self.skipTest("Native send realm batching is unavailable")

        first = Message(id=9, realm_id=8, recipient_id=4)
        second = Message(id=1, realm_id=2, recipient_id=4)
        third = Message(id=9, realm_id=8, recipient_id=5)
        requests = cast(
            list[SendMessageRequest],
            [
                Mock(message=first, dm_involved_user_ids={7}),
                Mock(message=second, dm_involved_user_ids={2, 3}),
                Mock(message=third, dm_involved_user_ids=None),
            ],
        )

        def render() -> tuple[list[int], list[tuple[int, list[int]]]]:
            calls: list[tuple[int, list[int]]] = []

            def build(
                messages: list[Message], realm_id: int, recipient_ids: dict[int, set[int]]
            ) -> dict[int, dict[str, object]]:
                calls.append((realm_id, [m.id for m in messages]))
                self.assertEqual(recipient_ids, {4: {2, 3}})
                return {m.id: {"realm": realm_id} for m in messages}

            with patch.object(MessageDict, "wide_dicts_for_new_messages", side_effect=build):
                result = message_send.get_wide_message_dicts(requests)
                self.assertEqual(message_send.get_wide_message_dicts([]), {})
            return list(result), calls

        with patch.object(message_send, "_build_prepared_send_realm_batches", None):
            expected = render()
        self.assertEqual(render(), expected)
        self.assertEqual(expected, ([9, 1], [(8, [9, 9]), (2, [1])]))

from unittest.mock import patch

from zerver.lib import message_cache
from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.types import UserDisplayRecipient
from zerver.models import Recipient


class MessageRecipientBatchRustTest(ZulipTestCase):
    def test_fetches_unique_ready_groups_once_and_preserves_output_order(self) -> None:
        native = message_cache._hydrate_prepared_message_recipient_batch
        if native is None:
            self.skipTest("Native batch recipient assembler is unavailable")
        person: UserDisplayRecipient = {
            "email": "s@example.test",
            "full_name": "Sender",
            "id": 3,
            "is_mirror_dummy": False,
        }
        dm_ids = {5: {3}}

        def render() -> list[list[tuple[str, object]]]:
            rows = [
                dict(
                    recipient_id=recipient,
                    recipient_type=kind,
                    recipient_type_id=channel,
                    sender_is_mirror_dummy=False,
                    sender_email="s@example.test",
                    sender_full_name="Sender",
                    sender_id=3,
                )
                for recipient, kind, channel in [
                    (5, Recipient.DIRECT_MESSAGE_GROUP, 3),
                    (6, Recipient.STREAM, 9),
                    (5, Recipient.DIRECT_MESSAGE_GROUP, 3),
                ]
            ]
            with patch.object(
                message_cache,
                "bulk_fetch_display_recipients",
                return_value={5: [person], 6: "کانال"},
            ) as fetch:
                message_cache.MessageDict.bulk_hydrate_recipient_info(rows, dm_ids)
            fetch.assert_called_once_with(
                {(5, Recipient.DIRECT_MESSAGE_GROUP, 3), (6, Recipient.STREAM, 9)}, dm_ids
            )
            return [list(row.items()) for row in rows]

        with patch.object(message_cache, "_hydrate_prepared_message_recipient_batch", None):
            expected = render()
        with patch.object(
            message_cache, "_hydrate_prepared_message_recipient_batch", wraps=native
        ) as assemble:
            actual = render()
        assemble.assert_called_once()
        self.assertEqual(actual, expected)
        self.assertEqual(actual[0], actual[2])

from unittest.mock import patch

from zerver.lib import message_cache
from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.types import DisplayRecipientT, UserDisplayRecipient
from zerver.models import Recipient


class MessageRecipientHydrationRustTest(ZulipTestCase):
    def test_display_only_matches_stream_single_and_multiple_members(self) -> None:
        native = message_cache._hydrate_prepared_message_recipient
        if native is None:
            self.skipTest("Native message recipient assembly is unavailable")
        earlier: UserDisplayRecipient = {
            "email": "a@example.test",
            "full_name": "A",
            "id": 3,
            "is_mirror_dummy": False,
        }
        later: UserDisplayRecipient = {
            "email": "z@example.test",
            "full_name": "Z",
            "id": 4,
            "is_mirror_dummy": True,
        }
        self_row: UserDisplayRecipient = {
            "email": "m@example.test",
            "full_name": "M",
            "id": 9,
            "is_mirror_dummy": False,
        }
        cases: list[tuple[int, DisplayRecipientT]] = [
            (Recipient.STREAM, "کانال"),
            (Recipient.DIRECT_MESSAGE_GROUP, [earlier]),
            (Recipient.DIRECT_MESSAGE_GROUP, [later]),
            (Recipient.DIRECT_MESSAGE_GROUP, [self_row]),
            (Recipient.DIRECT_MESSAGE_GROUP, [earlier, later]),
        ]
        for kind, display in cases:
            with self.subTest(kind=kind, display=display):
                row = dict(
                    recipient_type=kind,
                    recipient_type_id=7,
                    sender_is_mirror_dummy=False,
                    sender_email="m@example.test",
                    sender_full_name="سلام",
                    sender_id=9,
                )
                probe = row.copy()
                self.assertTrue(
                    native(probe, display, Recipient.STREAM, Recipient.DIRECT_MESSAGE_GROUP)
                )
                expected = row.copy()
                with patch.object(message_cache, "_hydrate_prepared_message_recipient", None):
                    message_cache.MessageDict.hydrate_recipient_info(expected, display)
                with patch.object(
                    message_cache, "_hydrate_prepared_message_recipient", wraps=native
                ) as assemble:
                    message_cache.MessageDict.hydrate_recipient_info(row, display)
                assemble.assert_called_once()
                self.assertEqual(list(row.items()), list(expected.items()))
                if isinstance(display, str) or len(display) > 1 or display == [self_row]:
                    self.assertIs(row["display_recipient"], display)

from unittest.mock import patch

from zerver.lib import message_cache
from zerver.lib.test_classes import ZulipTestCase


class MessageInternalFieldsRustTest(ZulipTestCase):
    def test_preserves_only_selected_client_fields_in_the_same_order(self) -> None:
        native = message_cache._strip_prepared_message_internal_fields
        if native is None:
            self.skipTest("Native internal field strip is unavailable")
        for keep in (False, True):
            with self.subTest(keep=keep):
                row = {
                    "content": "سلام",
                    "rendered_content": "<p>سلام</p>",
                    **dict.fromkeys(message_cache._MESSAGE_INTERNAL_FIELDS, 9),
                    "id": 4,
                    "can_access_sender": False,
                }
                expected = row.copy()
                with patch.object(message_cache, "_strip_prepared_message_internal_fields", None):
                    message_cache._strip_message_internal_fields(expected, keep)
                with patch.object(
                    message_cache, "_strip_prepared_message_internal_fields", wraps=native
                ) as strip:
                    message_cache._strip_message_internal_fields(row, keep)
                strip.assert_called_once()
                self.assertEqual(list(row.items()), list(expected.items()))
                self.assertEqual(
                    set(row), {"id", "content", "rendered_content"} if keep else {"id", "content"}
                )

    def test_missing_middle_required_field_keeps_original_error_order(self) -> None:
        with self.assertRaises(KeyError) as err:
            message_cache._strip_message_internal_fields(
                {"sender_realm_id": 1, "rendered_content": "<p>x</p>"}, False
            )
        self.assertEqual(err.exception.args, ("sender_avatar_source",))

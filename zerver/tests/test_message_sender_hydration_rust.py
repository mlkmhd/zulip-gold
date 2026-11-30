from unittest.mock import patch

from zerver.lib import message_cache
from zerver.lib.test_classes import ZulipTestCase


class MessageSenderHydrationRustTest(ZulipTestCase):
    def test_ready_sender_metadata_preserves_existing_order_and_types(self) -> None:
        native = message_cache._hydrate_prepared_message_senders
        if native is None:
            self.skipTest("Native sender metadata preparation is unavailable")
        ready = {
            9: {
                "full_name": "سلام",
                "email": "display@example.test",
                "delivery_email": "synthetic@example.test",
                "realm__string_id": "",
                "avatar_source": "D",
                "avatar_version": 0,
                "is_mirror_dummy": False,
                "email_address_visibility": 4,
            }
        }

        def render() -> list[list[tuple[str, object]]]:
            messages: list[dict[str, object]] = [
                {"sender_id": 9, "content": "first", "sender_full_name": "replace me"},
                {"sender_id": 9, "content": "second"},
            ]
            message_cache._hydrate_selected_message_senders(messages, ready)
            return [list(row.items()) for row in messages]

        with patch.object(message_cache, "_hydrate_prepared_message_senders", None):
            expected = render()
        with patch.object(message_cache, "_hydrate_prepared_message_senders", wraps=native) as bind:
            actual = render()
        bind.assert_called_once()
        self.assertEqual(actual, expected)
        self.assertEqual(ready[9]["full_name"], "سلام")

    def test_missing_preselected_sender_still_raises_key_error(self) -> None:
        with self.assertRaises(KeyError) as error:
            message_cache._hydrate_selected_message_senders([{"sender_id": 77}], {})
        self.assertEqual(error.exception.args, (77,))

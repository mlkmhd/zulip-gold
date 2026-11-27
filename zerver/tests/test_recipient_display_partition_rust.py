from random import Random
from unittest.mock import patch

from zerver.lib import display_recipient
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Recipient


class RecipientDisplayPartitionRustTest(ZulipTestCase):
    def test_native_partition_preserves_set_order_and_objects(self) -> None:
        backend = display_recipient._rust_display_recipient_partition
        if backend is None:
            self.skipTest("Rust recipient display partition unavailable")
        random = Random(207)
        rows = {
            (index, random.choice([1, Recipient.STREAM, 3, 1 << 100]), random.randrange(10000))
            for index in range(1200)
        }
        for cases in (set(), {(1, Recipient.STREAM, 9)}, rows):
            with patch.object(display_recipient, "_rust_display_recipient_partition", None):
                expected = display_recipient._partition_display_recipients(cases, Recipient.STREAM)
            actual = display_recipient._partition_display_recipients(cases, Recipient.STREAM)
            self.assertEqual([list(group) for group in actual], [list(group) for group in expected])
            incoming = {id(row) for row in cases}
            self.assertEqual({id(row) for group in actual for row in group}, incoming)
        self.assertIsNone(backend.partition_prepared_display_recipients({(1, True, 9)}, 2))

    def test_mixed_message_fetch_uses_native_partition(self) -> None:
        backend = display_recipient._rust_display_recipient_partition
        if backend is None:
            self.skipTest("Rust recipient display partition unavailable")
        user = self.example_user("hamlet")
        other = self.example_user("othello")
        self.login_user(user)
        self.subscribe(user, "Verona")
        channel = self.send_stream_message(user, "Verona", "prepared channel")
        direct = self.send_personal_message(other, user, "prepared direct message")

        def fetch() -> dict[int, object]:
            response = self.client_get("/json/messages", {"message_ids": f"[{channel}, {direct}]"})
            return {
                message["id"]: message["display_recipient"]
                for message in self.assert_json_success(response)["messages"]
            }

        with patch.object(display_recipient, "_rust_display_recipient_partition", None):
            expected = fetch()
        with patch.object(
            backend,
            "partition_prepared_display_recipients",
            wraps=backend.partition_prepared_display_recipients,
        ) as witness:
            actual = fetch()
        self.assertEqual(actual, expected)
        self.assertEqual(actual[channel], "Verona")
        self.assertIn(direct, actual)
        self.assertTrue(any(len(call.args[0]) == 2 for call in witness.call_args_list))

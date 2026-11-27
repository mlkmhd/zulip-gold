from itertools import product
from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.lib import message
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Message


class GroupDmMemberIdsRustTest(SimpleTestCase):
    def test_member_format_preserves_numeric_order_and_duplicates(self) -> None:
        backend = message._rust_group_dm_member_ids
        if backend is None:
            self.skipTest("Rust prepared group DM member IDs unavailable")
        values = (0, 12, 2, -5, (1 << 63) - 1)
        for count in range(4):
            for case in product(values, repeat=count):
                prepared = list(case)
                expected = ",".join(str(value) for value in sorted(prepared))
                self.assertEqual(backend.format_prepared_group_dm_member_ids(prepared), expected)
                self.assertEqual(message._format_group_dm_members(prepared), expected)
                self.assertEqual(prepared, list(case))

    def test_large_member_id_keeps_python_integer_formatting(self) -> None:
        member_ids = [1 << 90, 7, 2, 7]
        self.assertEqual(message._format_group_dm_members(member_ids), f"2,7,7,{1 << 90}")


class GroupDmMemberIdsFetchRustTest(ZulipTestCase):
    def test_prepared_group_recipient_uses_native_formatter(self) -> None:
        backend = message._rust_group_dm_member_ids
        if backend is None:
            self.skipTest("Rust prepared group DM member IDs unavailable")
        sender = self.example_user("hamlet")
        peers = [self.example_user("othello"), self.example_user("cordelia")]
        msg_id = self.send_group_direct_message(sender, peers, "synthetic group metadata")
        recipient_id = Message.objects.get(id=msg_id).recipient_id
        with patch.object(
            backend,
            "format_prepared_group_dm_member_ids",
            wraps=backend.format_prepared_group_dm_member_ids,
        ) as witness:
            actual = message.direct_message_group_users(recipient_id)
        expected_ids = sorted(user.id for user in [sender, *peers])
        self.assertEqual(actual, ",".join(map(str, expected_ids)))
        witness.assert_called_once_with(expected_ids)

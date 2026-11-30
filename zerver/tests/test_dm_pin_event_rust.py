from unittest.mock import patch

from zerver.actions import direct_message_groups
from zerver.lib.test_classes import ZulipTestCase


class DirectMessagePinEventRustTest(ZulipTestCase):
    def test_pin_event_keeps_the_selected_participant_order_and_empty_self(self) -> None:
        native = direct_message_groups._build_prepared_dm_pin_event
        if native is None:
            self.skipTest("Native DM pin event builder is unavailable")
        for members, own_id, pinned in (
            ({9, -2, 7, 2**70}, 9, True),
            ({5}, 5, False),
        ):
            with self.subTest(pinned=pinned):
                with patch.object(direct_message_groups, "_build_prepared_dm_pin_event", None):
                    expected = direct_message_groups._build_dm_pin_event(members, own_id, pinned)
                with patch.object(
                    direct_message_groups, "_build_prepared_dm_pin_event", wraps=native
                ) as build:
                    actual = direct_message_groups._build_dm_pin_event(members, own_id, pinned)
                build.assert_called_once()
                self.assertEqual(list(actual.items()), list(expected.items()))
                self.assertEqual(actual["user_ids"], sorted(members - {own_id}))
                self.assertIs(actual["pinned"], pinned)

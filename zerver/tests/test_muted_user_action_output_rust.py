from unittest import TestCase
from unittest.mock import patch

from zerver.actions import muted_users as actions
from zerver.lib.event_types import MutedUser


class MutedUserActionOutputRustTest(TestCase):
    def test_muted_users_event_preserves_typed_rows_and_order(self) -> None:
        rows = [MutedUser(id=8, timestamp=0), MutedUser(id=4, timestamp=32)]
        for data in ([], rows):
            with self.subTest(data=data):
                actual = actions._muted_users_event(data)
                with patch.object(actions, "_build_prepared_muted_users_event", None):
                    expected = actions._muted_users_event(data)
                self.assertEqual(actual.model_dump(), expected.model_dump())
                self.assertEqual([row.id for row in actual.muted_users], [row.id for row in data])

    def test_audit_keeps_original_id_and_key(self) -> None:
        class UserId(int):
            pass

        user_id = UserId(7)
        for unmuting, field in ((False, "muted_user_id"), (True, "unmuted_user_id")):
            with self.subTest(unmuting=unmuting):
                actual = actions._muted_user_audit(user_id, unmuting=unmuting)
                with patch.object(actions, "_build_prepared_muted_user_audit", None):
                    expected = actions._muted_user_audit(user_id, unmuting=unmuting)
                self.assertEqual(actual, expected)
                self.assertEqual(actual, {field: user_id})
                self.assertIs(actual[field], user_id)

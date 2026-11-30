from unittest.mock import patch

import orjson

from zerver.actions import invites
from zerver.lib.test_classes import ZulipTestCase


class InvitationListRustTest(ZulipTestCase):
    def test_order_null_expiry_and_optional_shapes_match_reference(self) -> None:
        native = invites._assemble_prepared_invitation_list
        if native is None:
            self.skipTest("Native invitation list formatter is unavailable")
        single = invites.PreregistrationInviteData(
            email="example@example.invalid",
            invited_by_user_id=1,
            invited=23,
            expiry_date=None,
            id=4,
            invited_as=5,
            is_multiuse=False,
            notify_referrer_on_join=True,
        )
        multi = invites.MultiuseInviteData(
            invited_by_user_id=1,
            invited=-1,
            expiry_date=12,
            id=7,
            link_url="https://example.invalid/fixture",
            invited_as=5,
            is_multiuse=True,
        )
        rows: list[invites.PreregistrationInviteData | invites.MultiuseInviteData] = [
            single,
            multi,
            single,
        ]
        with patch.object(invites, "_assemble_prepared_invitation_list", None):
            expected = invites._assemble_invitation_list(rows)
        with patch.object(invites, "_assemble_prepared_invitation_list", wraps=native) as witness:
            actual = invites._assemble_invitation_list(rows)
        witness.assert_called_once()
        self.assertEqual(orjson.dumps(actual), orjson.dumps(expected))
        self.assertIsNot(actual[0], actual[2])
        self.assertEqual(invites._assemble_invitation_list([]), [])

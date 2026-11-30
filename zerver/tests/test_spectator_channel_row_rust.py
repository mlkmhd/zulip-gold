import json
from unittest.mock import patch

from zerver.lib import native_channel_payload
from zerver.lib.subscription_info import get_web_public_subs
from zerver.lib.test_classes import ZulipTestCase


class SpectatorChannelRowRustTest(ZulipTestCase):
    def test_prepared_rows_match_existing_spectator_order_defaults_and_colors(self) -> None:
        backend = native_channel_payload._spectator_backend
        if backend is None:
            self.skipTest("Native spectator channel row is unavailable")
        realm = self.example_user("hamlet").realm
        public_a = self.make_stream("spectator-payload-a", realm=realm, is_web_public=True)
        public_b = self.make_stream("spectator-payload-b", realm=realm, is_web_public=True)
        other = self.make_stream("spectator-payload-private", realm=realm, invite_only=True)
        with patch.object(native_channel_payload, "_spectator_backend", None):
            expected = get_web_public_subs(realm, {})
        with patch.object(
            backend,
            "assemble_prepared_spectator_channel_row",
            wraps=backend.assemble_prepared_spectator_channel_row,
        ) as native:
            actual = get_web_public_subs(realm, {})
        self.assertEqual(native.call_count, len(expected.subscriptions))
        self.assertEqual(json.dumps(actual.subscriptions), json.dumps(expected.subscriptions))
        by_id = {row["stream_id"]: row for row in actual.subscriptions}
        self.assertNotIn(other.id, by_id)
        self.assertIn(public_a.id, by_id)
        self.assertIn(public_b.id, by_id)
        self.assertNotEqual(by_id[public_a.id]["color"], by_id[public_b.id]["color"])
        self.assertFalse(by_id[public_a.id]["is_muted"])
        self.assertTrue(by_id[public_a.id]["in_home_view"])
        self.assertEqual(actual.unsubscribed, [])
        self.assertEqual(actual.never_subscribed, [])

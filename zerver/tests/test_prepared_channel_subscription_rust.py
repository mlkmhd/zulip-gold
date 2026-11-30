import json
from typing import Literal
from unittest.mock import patch

from zerver.lib import native_channel_payload
from zerver.lib.subscription_info import gather_subscriptions_helper
from zerver.lib.test_classes import ZulipTestCase


class PreparedChannelSubscriptionRustTest(ZulipTestCase):
    def test_selected_rows_match_all_subscriber_modes_without_a_flag(self) -> None:
        backend = native_channel_payload._subscription_backend
        if backend is None or native_channel_payload._backend is not None:
            self.skipTest("Compatible prepared channel subscription path is unavailable")
        user = self.example_user("hamlet")
        modes: tuple[bool | Literal["partial"], ...] = (False, "partial", True)
        for mode in modes:
            with self.subTest(mode=mode):
                with patch.object(native_channel_payload, "_subscription_backend", None):
                    expected = gather_subscriptions_helper(user, include_subscribers=mode)
                with patch.object(
                    backend,
                    "assemble_channel_subscription",
                    wraps=backend.assemble_channel_subscription,
                ) as native:
                    actual = gather_subscriptions_helper(user, include_subscribers=mode)
                self.assertTrue(native.called)
                self.assertIsNotNone(backend.assemble_channel_subscription(*native.call_args.args))
                self.assertEqual(
                    json.dumps(actual.subscriptions), json.dumps(expected.subscriptions)
                )
                self.assertEqual(json.dumps(actual.unsubscribed), json.dumps(expected.unsubscribed))
                self.assertEqual(
                    json.dumps(actual.never_subscribed), json.dumps(expected.never_subscribed)
                )

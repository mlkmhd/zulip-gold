from unittest.mock import patch

from zerver.lib import native_subscription_replay
from zerver.lib.events import apply_event
from zerver.lib.test_classes import ZulipTestCase


class SubscriptionPartitionRustTest(ZulipTestCase):
    def test_remove_tracks_order_duplicates_and_django_subscriber_cleanup(self) -> None:
        backend = native_subscription_replay._backend
        if backend is None:
            self.skipTest("Native subscription partition is unavailable")
        user = self.example_user("hamlet")
        for selected in (None, backend):
            for include in (False, True):
                first = {"stream_id": 23, "subscribers": [user.id, user.id]}
                second = {"stream_id": 26}
                third = {"stream_id": 23, "partial_subscribers": [user.id]}
                unsubscribed: list[object] = []
                state: dict[str, object] = {
                    "subscriptions": [first, second, third],
                    "unsubscribed": unsubscribed,
                }
                event: dict[str, object] = {
                    "type": "subscription",
                    "op": "remove",
                    "subscriptions": [{"stream_id": 23}, {"stream_id": 23}],
                }
                with patch.object(native_subscription_replay, "_backend", selected):
                    apply_event(
                        user,
                        state=state,
                        event=event,
                        client_gravatar=False,
                        slim_presence=False,
                        include_subscribers=include,
                        linkifier_url_template=False,
                        user_list_incomplete=False,
                        include_deactivated_groups=False,
                    )
                self.assertEqual(state["subscriptions"], [second])
                self.assertIs(state["unsubscribed"], unsubscribed)
                self.assertEqual(unsubscribed, [first, third])
                self.assertIs(unsubscribed[0], first)
                self.assertEqual(first["subscribers"], [user.id] if include else [user.id, user.id])
                self.assertEqual(third["partial_subscribers"], [] if include else [user.id])

    def test_nonstandard_subscribers_decline_without_mutating_selected_rows(self) -> None:
        backend = native_subscription_replay._backend
        if backend is None:
            self.skipTest("Native subscription partition is unavailable")
        first = {"stream_id": 23, "subscribers": [True]}
        rows = [first]
        state: dict[str, object] = {"subscriptions": rows, "unsubscribed": []}
        self.assertIsNone(
            native_subscription_replay.partition(state, {23}, True, self.example_user("hamlet"))
        )
        self.assertEqual(first["subscribers"], [True])

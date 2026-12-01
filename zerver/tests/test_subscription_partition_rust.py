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

    def test_add_keeps_roster_policy_order_duplicates_and_identity(self) -> None:
        backend = native_subscription_replay._addition_backend
        user = self.example_user("hamlet")
        for selected in (None, backend) if backend is not None else (None,):
            for include in (False, True):
                with self.subTest(native=selected is not None, include=include):
                    current = {"stream_id": 26}
                    first = {"stream_id": 23, "subscribers": [user.id]}
                    repeated = {"stream_id": 23, "partial_subscribers": [user.id]}
                    unaffected = {"stream_id": 37}
                    active = [current]
                    state: dict[str, object] = {
                        "subscriptions": active,
                        "unsubscribed": [unaffected, first],
                        "never_subscribed": [repeated, current, unaffected],
                    }
                    event: dict[str, object] = {
                        "type": "subscription",
                        "op": "add",
                        "subscriptions": [first, repeated, current],
                    }
                    with patch.object(native_subscription_replay, "_addition_backend", selected):
                        if selected is not None:
                            planned = native_subscription_replay.partition_addition(state, event)
                            assert planned is not None
                            self.assertIs(planned[0][0], first)
                            self.assertIs(planned[0][1], repeated)
                            self.assertEqual(planned[1], {23, 26})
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
                    self.assertIs(state["subscriptions"], active)
                    self.assertIs(active[0], current)
                    self.assertEqual(state["unsubscribed"], [unaffected])
                    self.assertEqual(state["never_subscribed"], [unaffected])
                    self.assert_length(active, 3)
                    if include:
                        self.assertIs(active[1], first)
                        self.assertIs(active[2], repeated)
                    else:
                        self.assertEqual(active[1:], [{"stream_id": 23}, {"stream_id": 23}])
                    self.assertEqual(first["subscribers"], [user.id])
                    self.assertEqual(repeated["partial_subscribers"], [user.id])

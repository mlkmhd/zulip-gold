from collections.abc import Callable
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

    def test_peer_replay_preserves_roster_shapes_counts_and_order(self) -> None:
        backend = native_subscription_replay._peer_backend
        user = self.example_user("hamlet")

        def apply(state: dict[str, object], *, op: str, include: bool) -> None:
            event: dict[str, object] = {
                "type": "subscription",
                "op": op,
                "stream_ids": [23, 24, 23],
                "user_ids": [3, 5, 3],
            }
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

        for selected in (None, backend) if backend is not None else (None,):
            for op in ("peer_add", "peer_remove"):
                for include in (False, True):
                    with self.subTest(native=selected is not None, op=op, include=include):
                        full = [7, 3, 7, 1]
                        partial = [8, 5, 2, 8]
                        subscribed = {
                            "stream_id": 23,
                            "subscribers": full,
                            "partial_subscribers": [99],
                            "subscriber_count": 41,
                        }
                        former = {"stream_id": 24, "partial_subscribers": partial}
                        other = {"stream_id": 30}
                        state: dict[str, object] = {
                            "subscriptions": [subscribed],
                            "unsubscribed": [former],
                            "never_subscribed": [other],
                        }
                        with patch.object(native_subscription_replay, "_peer_backend", selected):
                            combine = native_subscription_replay.replay_peers

                            def verify(
                                state: dict[str, object],
                                event: dict[str, object],
                                *,
                                add: bool,
                                require_native: bool = selected is not None,
                                replay: Callable[..., bool] = combine,
                            ) -> bool:
                                entered = replay(state, event, add=add)
                                if require_native:
                                    assert entered
                                return entered

                            with patch.object(
                                native_subscription_replay, "replay_peers", side_effect=verify
                            ) as witness:
                                apply(state, op=op, include=include)
                        if include:
                            witness.assert_called_once_with(
                                state,
                                {
                                    "type": "subscription",
                                    "op": op,
                                    "stream_ids": [23, 24, 23],
                                    "user_ids": [3, 5, 3],
                                },
                                add=op == "peer_add",
                            )
                            self.assertEqual(
                                subscribed["subscribers"],
                                [1, 3, 5, 7] if op == "peer_add" else [7, 7, 1],
                            )
                            self.assertEqual(
                                former["partial_subscribers"],
                                [2, 3, 5, 8] if op == "peer_add" else [8, 2, 8],
                            )
                        else:
                            witness.assert_not_called()
                            self.assertIs(subscribed["subscribers"], full)
                            self.assertIs(former["partial_subscribers"], partial)
                        self.assertEqual(subscribed["subscriber_count"], 41)
                        self.assertEqual(subscribed["partial_subscribers"], [99])
                        self.assertEqual(state["never_subscribed"], [{"stream_id": 30}])

    def test_native_peer_replay_declines_unusual_row_before_any_edit(self) -> None:
        backend = native_subscription_replay._peer_backend
        if backend is None:
            self.skipTest("Native subscription peer replay is unavailable")
        first = {"stream_id": 23, "subscribers": [9]}
        invalid = {"stream_id": 23, "subscribers": [True]}
        state: dict[str, object] = {
            "subscriptions": [first],
            "unsubscribed": [invalid],
            "never_subscribed": [],
        }
        event: dict[str, object] = {"stream_ids": [23], "user_ids": [1]}
        self.assertIs(backend.replay_prepared_subscription_peers(state, event, True), False)
        self.assertEqual(first["subscribers"], [9])
        self.assertEqual(invalid["subscribers"], [True])

    def test_prepared_subscription_update_follows_active_snapshot(self) -> None:
        backend = native_subscription_replay._update_backend
        user = self.example_user("hamlet")
        for selected in (None, backend) if backend is not None else (None,):
            for value in (True, False, None, "خاکستری"):
                with self.subTest(native=selected is not None, value=value):
                    first = {"stream_id": 25, "custom": False}
                    unaffected = {"stream_id": 21}
                    duplicate = {"stream_id": 25}
                    former = {"stream_id": 25, "custom": False}
                    rows = [first, unaffected, duplicate]
                    state: dict[str, object] = {
                        "subscriptions": rows,
                        "unsubscribed": [former],
                    }
                    event: dict[str, object] = {
                        "type": "subscription",
                        "op": "update",
                        "stream_id": 25,
                        "property": "custom",
                        "value": value,
                    }
                    with patch.object(native_subscription_replay, "_update_backend", selected):
                        with patch.object(
                            native_subscription_replay,
                            "replay_update",
                            wraps=native_subscription_replay.replay_update,
                        ) as witness:
                            apply_event(
                                user,
                                state=state,
                                event=event,
                                client_gravatar=False,
                                slim_presence=False,
                                include_subscribers=False,
                                linkifier_url_template=False,
                                user_list_incomplete=False,
                                include_deactivated_groups=False,
                            )
                        witness.assert_called_once_with(state, event)
                    self.assertIs(state["subscriptions"], rows)
                    self.assertIs(rows[0], first)
                    self.assertIs(first["custom"], value)
                    self.assertIs(duplicate["custom"], value)
                    self.assertEqual(unaffected, {"stream_id": 21})
                    self.assertIs(former["custom"], False)

    def test_native_subscription_update_declines_invalid_row_before_edit(self) -> None:
        backend = native_subscription_replay._update_backend
        if backend is None:
            self.skipTest("Native subscription update replay is unavailable")
        first = {"stream_id": 25}
        untouched = {"stream_id": True}
        state: dict[str, object] = {"subscriptions": [first, untouched]}
        event: dict[str, object] = {"stream_id": 25, "property": "color", "value": "#eee"}
        self.assertIs(backend.replay_prepared_subscription_update(state, event), False)
        self.assertEqual(first, {"stream_id": 25})
        self.assertIs(
            backend.replay_prepared_subscription_update({"subscriptions": [first]}, event), True
        )
        self.assertEqual(first, {"stream_id": 25, "color": "#eee"})

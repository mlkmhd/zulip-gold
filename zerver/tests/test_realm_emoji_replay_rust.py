from unittest.mock import patch

from zerver.lib import native_realm_emoji_replay
from zerver.lib.event_types import RealmEmojiUpdateData
from zerver.lib.events import apply_event
from zerver.lib.test_classes import ZulipTestCase


class RealmEmojiReplayRustTest(ZulipTestCase):
    def apply_emoji(self, state: dict[str, object], event: dict[str, object]) -> None:
        apply_event(
            self.example_user("hamlet"),
            state=state,
            event=event,
            client_gravatar=False,
            slim_presence=False,
            include_subscribers=False,
            linkifier_url_template=False,
            user_list_incomplete=False,
            include_deactivated_groups=False,
        )

    def test_legacy_replacement_and_modern_events_preserve_references(self) -> None:
        backend = native_realm_emoji_replay._backend
        if backend is None:
            self.skipTest("Native organization emoji replay is unavailable")
        one: dict[str, object] = {"id": "1", "name": "سلام", "deactivated": True}
        two: dict[str, object] = {"id": "2", "name": "ok"}
        incoming = {"1": one}
        state: dict[str, object] = {}
        with patch.object(
            backend, "replay_realm_emoji_event", wraps=backend.replay_realm_emoji_event
        ) as replay:
            self.apply_emoji(
                state, {"type": "realm_emoji", "op": "update", "realm_emoji": incoming}
            )
            self.assertIs(state["realm_emoji"], incoming)
            self.apply_emoji(state, {"type": "realm_emoji", "op": "add", "emoji": two})
            self.assertIs(incoming["2"], two)
            self.apply_emoji(
                state,
                {
                    "type": "realm_emoji",
                    "op": "update_one",
                    "emoji_id": "1",
                    "data": {"deactivated": None, "name": "ignored"},
                },
            )
        self.assertEqual(replay.call_count, 3)
        self.assertIs(state["realm_emoji"], incoming)
        self.assertIs(incoming["1"], one)
        self.assertEqual(list(incoming), ["1", "2"])
        self.assertIsNone(one["deactivated"])
        self.assertEqual(one["name"], "سلام")

    def test_absent_update_leaves_map_unchanged_and_unknown_target_falls_back(self) -> None:
        initial: dict[str, object] = {}
        state: dict[str, object] = {"realm_emoji": initial}
        event: dict[str, object] = {
            "type": "realm_emoji",
            "op": "update_one",
            "emoji_id": "missing",
            "data": {},
        }
        self.apply_emoji(state, event)
        self.assertIs(state["realm_emoji"], initial)
        self.assertEqual(initial, {})
        event["data"] = {"deactivated": True}
        backend = native_realm_emoji_replay._backend
        if backend is not None:
            self.assertIsNone(
                backend.replay_realm_emoji_event(initial, event, RealmEmojiUpdateData.model_fields)
            )
        with self.assertRaises(KeyError):
            self.apply_emoji(state, event)
        self.assertEqual(initial, {})

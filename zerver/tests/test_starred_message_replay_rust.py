from unittest.mock import patch

from zerver.lib import native_starred_message_replay
from zerver.lib.events import apply_event
from zerver.lib.test_classes import ZulipTestCase


class StarredMessageReplayRustTest(ZulipTestCase):
    def apply_stars(self, state: dict[str, object], op: str, messages: list[int]) -> None:
        apply_event(
            self.example_user("hamlet"),
            state=state,
            event={
                "type": "update_message_flags",
                "flag": "starred",
                "op": op,
                "messages": messages,
            },
            client_gravatar=False,
            slim_presence=False,
            include_subscribers=False,
            linkifier_url_template=False,
            user_list_incomplete=False,
            include_deactivated_groups=False,
        )

    def test_append_and_remove_preserve_duplicates_and_replacement_rules(self) -> None:
        backend = native_starred_message_replay._backend
        if backend is None:
            self.skipTest("Native starred-message replay is unavailable")
        for selected in (None, backend):
            initial = [16, 8, 16]
            state: dict[str, object] = {"starred_messages": initial}
            with patch.object(native_starred_message_replay, "_backend", selected):
                self.apply_stars(state, "add", [8, 17, 8])
                self.assertIs(state["starred_messages"], initial)
                self.assertEqual(initial, [16, 8, 16, 8, 17, 8])
                self.apply_stars(state, "remove", [8, 8])
                replacement = state["starred_messages"]
                self.assertIsNot(replacement, initial)
                self.assertEqual(replacement, [16, 16, 17])
                self.apply_stars(state, "remove", [])
                self.assertIsNot(state["starred_messages"], replacement)
                self.assertEqual(state["starred_messages"], replacement)

                shared = [5, 3]
                alias: dict[str, object] = {"starred_messages": shared}
                self.apply_stars(alias, "add", shared)
                self.assertIs(alias["starred_messages"], shared)
                self.assertEqual(shared, [5, 3, 5, 3])

    def test_out_of_range_message_id_retains_python_behavior(self) -> None:
        large = 2**100
        state: dict[str, object] = {"starred_messages": [large, 3, 1, 3]}
        backend = native_starred_message_replay._backend
        if backend is not None:
            self.assertIsNone(
                backend.replay_starred_message_event(state["starred_messages"], "remove", [large])
            )
        self.apply_stars(state, "remove", [large, 1])
        self.assertEqual(state["starred_messages"], [3, 3])

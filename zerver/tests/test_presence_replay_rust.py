from unittest.mock import patch

from zerver.lib import native_presence
from zerver.lib.events import apply_event
from zerver.lib.test_classes import ZulipTestCase


class PresenceReplayRustTest(ZulipTestCase):
    def apply_presence(
        self, state: dict[str, object], event: dict[str, object], slim: bool, simplified: bool
    ) -> None:
        apply_event(
            self.example_user("hamlet"),
            state=state,
            event=event,
            client_gravatar=False,
            slim_presence=slim,
            include_subscribers=False,
            linkifier_url_template=False,
            user_list_incomplete=False,
            include_deactivated_groups=False,
            simplified_presence_events=simplified,
        )

    def test_three_wire_formats_use_the_same_lookup_and_preserve_cursor(self) -> None:
        backend = native_presence._replay_backend
        if backend is None:
            self.skipTest("Native presence replay is unavailable")
        cases: tuple[tuple[dict[str, object], bool, bool, int | str, str], ...] = (
            (
                {"type": "presence", "user_id": 45, "email": "user@example.test"},
                False,
                False,
                45,
                "user@example.test",
            ),
            ({"type": "presence", "user_id": 45}, True, False, 45, "45"),
            ({"type": "presence", "presences": {"45": {}, "77": {}}}, False, True, "45", "45"),
        )
        for event, slim, simplified, user_id, key in cases:
            with self.subTest(slim=slim, simplified=simplified):
                for selected in (None, backend):
                    entries: dict[str, object] = {"untouched": {}}
                    state: dict[str, object] = {
                        "presences": entries,
                        "presence_last_update_id": 300,
                    }
                    row = {"timestamp": 123}
                    with (
                        patch.object(native_presence, "_replay_backend", selected),
                        patch(
                            "zerver.lib.events.get_presence_for_user", return_value={key: row}
                        ) as lookup,
                    ):
                        self.apply_presence(state, event, slim, simplified)
                    lookup.assert_called_once_with(user_id, slim or simplified)
                    self.assertEqual(state["presence_last_update_id"], 300)
                    self.assertIs(state["presences"], entries)
                    self.assertIs(entries[key], row)
                    self.assertEqual(list(entries), ["untouched", key])

    def test_lookup_precedes_missing_destination_and_empty_event_never_reads(self) -> None:
        modern: dict[str, object] = {"type": "presence", "presences": {}}
        with (
            patch("zerver.lib.events.get_presence_for_user") as lookup,
            self.assertRaises(StopIteration),
        ):
            self.apply_presence({"presences": {}}, modern, False, True)
        lookup.assert_not_called()

        slim: dict[str, object] = {"type": "presence", "user_id": 45}
        with (
            patch("zerver.lib.events.get_presence_for_user", return_value={"45": {}}) as lookup,
            self.assertRaises(KeyError),
        ):
            self.apply_presence({}, slim, True, False)
        lookup.assert_called_once_with(45, True)

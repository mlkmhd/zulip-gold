from unittest.mock import patch

from zerver.lib import native_user_group_replay
from zerver.lib.events import apply_event
from zerver.lib.test_classes import ZulipTestCase


class UserGroupReplayRustTest(ZulipTestCase):
    def apply_group(self, state: dict[str, object], event: dict[str, object]) -> None:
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

    def test_add_and_update_preserve_order_duplicates_and_original_objects(self) -> None:
        backend = native_user_group_replay._backend
        if backend is None:
            self.skipTest("Native group replay is unavailable")
        for selected in (None, backend):
            first = {"id": 4, "name": "first"}
            added = {"id": 4, "name": "second"}
            lower = {"id": 2, "name": "lower"}
            groups = [first, lower]
            state: dict[str, object] = {"realm_user_groups": groups}
            with patch.object(native_user_group_replay, "_backend", selected):
                self.apply_group(state, {"type": "user_group", "op": "add", "group": added})
                self.assertIs(state["realm_user_groups"], groups)
                self.assertEqual(groups, [lower, first, added])
                self.assertIs(groups[1], first)
                self.assertIs(groups[2], added)
                self.apply_group(
                    state,
                    {
                        "type": "user_group",
                        "op": "update",
                        "group_id": 4,
                        "data": {"name": "گروه", "description": ""},
                    },
                )
            self.assertEqual(first, {"id": 4, "name": "گروه", "description": ""})
            self.assertEqual(added, first)
            self.assertEqual(lower["name"], "lower")
            self.assertIs(state["realm_user_groups"], groups)

    def test_unusual_id_and_identifier_patch_use_existing_python(self) -> None:
        large = 2**90
        row = {"id": large, "name": "original"}
        state: dict[str, object] = {"realm_user_groups": [row]}
        event: dict[str, object] = {
            "type": "user_group",
            "op": "update",
            "group_id": large,
            "data": {"id": 7},
        }
        self.assertFalse(native_user_group_replay.apply(state, event))
        self.assertEqual(row["id"], large)
        self.apply_group(state, event)
        self.assertEqual(row["id"], 7)

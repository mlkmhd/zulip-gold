from unittest import TestCase

from zerver.lib import native_unread_replay


class UnreadPrivateRecordingRustTest(TestCase):
    def test_recording_touches_only_the_selected_bucket(self) -> None:
        record = native_unread_replay.record_prepared_private_unread_arrival
        if record is None:
            self.skipTest("requires current native private unread recording")
        pm: dict[int, dict[str, int]] = {}
        huddle: dict[int, dict[str, str]] = {}
        saved = {3}
        state = {"pm_dict": pm, "huddle_dict": huddle, "mentions": saved}
        large_id = 10**80
        record(state, large_id, large_id + 1, False)
        record(state, 4, "1,3,5", True)
        self.assertEqual(pm, {large_id: {"other_user_id": large_id + 1}})
        self.assertEqual(huddle, {4: {"user_ids_string": "1,3,5"}})
        self.assertIs(state["mentions"], saved)
        self.assertEqual(saved, {3})

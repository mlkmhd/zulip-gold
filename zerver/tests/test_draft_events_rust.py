from unittest.mock import patch

from zerver.lib import drafts
from zerver.lib.event_types import DraftsRemoveEvent
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Draft


class DraftEventsRustTest(ZulipTestCase):
    def test_order_empty_add_and_update_from_the_same_formatter(self) -> None:
        native = drafts._build_prepared_draft_event
        if native is None:
            self.skipTest("Native draft event assembler is unavailable")

        first = Draft(id=41, content="سلام اول")
        second = Draft(id=2, content="سلام دوم")

        def display(draft: Draft, *, rust_display_for_event: bool) -> dict[str, object]:
            self.assertTrue(rust_display_for_event)
            return {
                "id": draft.id,
                "content": draft.content,
                "timestamp": 42,
                "topic": "",
                "type": "private",
                "to": [],
            }

        def render() -> list[dict[str, object]]:
            with patch.object(Draft, "to_dict", autospec=True, side_effect=display) as to_dict:
                result = [
                    drafts._build_drafts_add_event([first, second]).model_dump(),
                    drafts._build_drafts_add_event([]).model_dump(),
                    drafts._build_drafts_update_event(second).model_dump(),
                ]
            self.assertEqual(
                [call.args[0] for call in to_dict.call_args_list], [first, second, second]
            )
            return result

        with patch.object(drafts, "_build_prepared_draft_event", None):
            expected = render()
        with patch.object(drafts, "_build_prepared_draft_event", wraps=native) as build:
            self.assertEqual(render(), expected)
            self.assertEqual(build.call_count, 3)

    def test_remove_uses_the_saved_id_and_same_event_model(self) -> None:
        native = drafts._build_prepared_draft_remove_event
        if native is None:
            self.skipTest("Native draft removal event assembler is unavailable")

        for draft_id in (1, 2**63 - 1, 2**80):
            expected = {"type": "drafts", "op": "remove", "draft_id": draft_id}
            with (
                self.subTest(draft_id=draft_id),
                patch.object(drafts, "_build_prepared_draft_remove_event", wraps=native) as build,
            ):
                self.assertEqual(drafts._build_drafts_remove_event(draft_id).model_dump(), expected)
                build.assert_called_once_with(draft_id, DraftsRemoveEvent)

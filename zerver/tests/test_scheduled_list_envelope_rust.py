from unittest import TestCase
from unittest.mock import patch

from zerver.models.scheduled_jobs import APIReminderDirectMessageDict
from zerver.views import scheduled_messages as views


class ScheduledListEnvelopeRustTest(TestCase):
    def test_prepared_list_preserves_key_and_value_identity(self) -> None:
        rows: list[APIReminderDirectMessageDict] = []
        with patch.object(views, "_build_prepared_scheduled_list_envelope", None):
            reference = views._scheduled_list_envelope("reminders", rows)
        current = views._scheduled_list_envelope("reminders", rows)
        self.assertEqual(current, reference)
        self.assertEqual(list(current), ["reminders"])
        self.assertIs(current["reminders"], rows)

    def test_supported_backend_dispatches_exact_prepared_key(self) -> None:
        render = views._build_prepared_scheduled_list_envelope
        if render is None:
            self.skipTest("requires current native scheduled response envelope")
        with patch.object(views, "_build_prepared_scheduled_list_envelope", wraps=render) as native:
            result = views._scheduled_list_envelope("scheduled_messages", [])
        self.assertEqual(result, {"scheduled_messages": []})
        native.assert_called_once_with("scheduled_messages", [])

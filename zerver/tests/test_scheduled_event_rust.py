from unittest.mock import patch

from zerver.actions import scheduled_messages
from zerver.lib import scheduled_messages as scheduled_message_lib
from zerver.lib.test_classes import ZulipTestCase


class ScheduledEventRustTest(ZulipTestCase):
    def test_empty_add_preserves_the_event_type_and_field(self) -> None:
        native = scheduled_messages._build_prepared_scheduled_add_event
        if native is None:
            self.skipTest("Native scheduled event builder is unavailable")
        for reminder in (False, True):
            with self.subTest(reminder=reminder):
                with patch.object(scheduled_messages, "_build_prepared_scheduled_add_event", None):
                    expected = scheduled_messages._new_scheduled_event([], reminder=reminder)
                with patch.object(
                    scheduled_messages, "_build_prepared_scheduled_add_event", wraps=native
                ) as build:
                    actual = scheduled_messages._new_scheduled_event([], reminder=reminder)
                build.assert_called_once()
                self.assertIs(type(actual), type(expected))
                self.assertEqual(
                    list(actual.model_dump().items()), list(expected.model_dump().items())
                )

    def test_removal_selects_one_exact_identifier(self) -> None:
        native = scheduled_message_lib._build_prepared_scheduled_remove_event
        if native is None:
            self.skipTest("Native scheduled removal event builder is unavailable")
        for reminder, key in ((False, "scheduled_message_id"), (True, "reminder_id")):
            with (
                self.subTest(reminder=reminder),
                patch.object(scheduled_message_lib, "_build_prepared_scheduled_remove_event", None),
            ):
                expected = scheduled_message_lib.build_scheduled_remove_event(
                    2**70, reminder=reminder
                )
                with patch.object(
                    scheduled_message_lib, "_build_prepared_scheduled_remove_event", wraps=native
                ) as build:
                    actual = scheduled_message_lib.build_scheduled_remove_event(
                        2**70, reminder=reminder
                    )
                build.assert_called_once()
                self.assertIs(type(actual), type(expected))
                self.assertEqual(
                    list(actual.model_dump().items()), list(expected.model_dump().items())
                )
                self.assertEqual(list(actual.model_dump())[-1], key)

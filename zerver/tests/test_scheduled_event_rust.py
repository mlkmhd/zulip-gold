from unittest.mock import patch

from zerver.actions import scheduled_messages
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

from unittest import TestCase
from unittest.mock import Mock, patch

from zerver.lib import reminders


class ReminderLeadRustTest(TestCase):
    def test_translation_is_lazy_and_note_is_not_reinterpreted(self) -> None:
        for note in (None, "", "{123}", "فارسی\n🙂\ud800"):
            with self.subTest(note=note):
                without_note = Mock(return_value="plain")
                with_note = Mock(return_value="Note:\n > {note}")
                result = reminders._format_reminder_lead(note, without_note, with_note)
                if note:
                    self.assertEqual(result, "Note:\n > " + note)
                    with_note.assert_called_once_with()
                    without_note.assert_not_called()
                else:
                    self.assertEqual(result, "plain")
                    without_note.assert_called_once_with()
                    with_note.assert_not_called()

    def test_template_error_surfaces_without_trying_other_translation(self) -> None:
        without_note = Mock(return_value="plain")
        with_note = Mock(return_value="{unexpected}")
        with self.assertRaisesRegex(KeyError, "unexpected"):
            reminders._format_reminder_lead("title", without_note, with_note)
        without_note.assert_not_called()

    def test_compatible_package_dispatches(self) -> None:
        native = reminders._render_prepared_reminder_lead
        if native is None:
            self.skipTest("requires current Rust reminder-lead helper")
        with patch.object(reminders, "_render_prepared_reminder_lead", wraps=native) as render:
            self.assertEqual(
                reminders._format_reminder_lead("hello", lambda: "plain", lambda: "'{note}'"),
                "'hello'",
            )
        self.assertEqual(render.call_count, 1)

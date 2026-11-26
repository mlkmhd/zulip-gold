from unittest import TestCase
from unittest.mock import patch

from django_stubs_ext import StrPromise

from zerver.lib import reminders


class ReminderCaptionRustTest(TestCase):
    def test_prepared_caption_keeps_variant_unicode_and_context(self) -> None:
        kind = reminders.ReminderRecipientType.CHANNEL
        formats: dict[reminders.ReminderRecipientType, dict[str, str | StrPromise]] = {
            kind: {"text": "{sender} wrote", "widget": "{sender} sent a [{widget}]"}
        }
        for widget, expected in [
            (None, "ش wrote"),
            ("", "ش sent a []"),
            ("poll", "ش sent a [poll]"),
        ]:
            with self.subTest(widget=widget):
                original, current = {"sender": "ش"}, {"sender": "ش"}
                with patch.object(reminders, "_render_prepared_reminder_caption", None):
                    reference = reminders._format_reminder_caption(formats, kind, original, widget)
                self.assertEqual(
                    reminders._format_reminder_caption(formats, kind, current, widget), expected
                )
                self.assertEqual(reference, expected)
                self.assertEqual(current, original)

    def test_widget_context_is_updated_before_missing_template_error(self) -> None:
        kind = reminders.ReminderRecipientType.NOTE_TO_SELF
        context: dict[str, str] = {}
        with self.assertRaises(KeyError):
            reminders._format_reminder_caption({}, kind, context, "todo")
        self.assertEqual(context, {"widget": "todo"})

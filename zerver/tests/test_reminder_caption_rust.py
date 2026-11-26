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

    def test_prepared_reminder_context_keeps_order_and_localized_mention_calls(self) -> None:
        channel = reminders._prepare_reminder_channel_context("نویسنده", "#here", "عنوان")
        self.assertEqual(
            list(channel.items()),
            [
                ("user_silent_mention", "نویسنده"),
                ("conversation_url", "#here"),
                ("topic_pretty_link", "عنوان"),
            ],
        )
        for data, kind in [
            ([], reminders.ReminderRecipientType.NOTE_TO_SELF),
            (["آ", "ب"], reminders.ReminderRecipientType.PRIVATE),
        ]:
            with self.subTest(kind=kind):
                with patch.object(
                    reminders, "format_sorted_user_mentions", return_value="آ و ب"
                ) as render:
                    actual = reminders._prepare_reminder_direct_context("نویسنده", "#here", data)
                with (
                    patch.object(reminders, "format_sorted_user_mentions", return_value="آ و ب"),
                    patch.object(reminders, "_rust_prepared_reminder_context", None),
                ):
                    expected = reminders._prepare_reminder_direct_context("نویسنده", "#here", data)
                self.assertIs(actual[0], kind)
                self.assertEqual(list(actual[1].items()), list(expected[1].items()))
                if data:
                    render.assert_called_once_with(data)
                    self.assertIs(render.call_args.args[0], data)
                else:
                    render.assert_not_called()

    def test_prepared_reminder_context_propagates_formatter_failure_once(self) -> None:
        failure = ValueError("localized formatter failed")
        with (
            patch.object(reminders, "format_sorted_user_mentions", side_effect=failure) as render,
            self.assertRaises(ValueError) as error,
        ):
            reminders._prepare_reminder_direct_context("sender", "#here", ["recipient"])
        self.assertIs(error.exception, failure)
        render.assert_called_once_with(["recipient"])

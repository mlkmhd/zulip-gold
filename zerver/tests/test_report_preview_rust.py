from itertools import product
from unittest.mock import patch

from django.test import SimpleTestCase
from django.utils.translation import gettext, gettext_lazy, override
from typing_extensions import override as type_override

from zerver.lib import message_report
from zerver.lib.message_report import (
    format_report_confirmation,
    format_report_heading,
    format_report_preview,
)


class ReportPreviewRustTest(SimpleTestCase):
    def test_prepared_preview_matches_python(self) -> None:
        if message_report._format_prepared_report_preview is None:
            self.skipTest("Rust report preview is unavailable")
        tick = chr(96)
        text = ("", "متن", "a\nb", "💛", tick * 3 + "\nquoted\n" + tick * 3, "\ud800")
        with override("fr"):
            reason = gettext_lazy("Other")
            for description, link, body in product(text, repeat=3):
                with patch.object(message_report, "_format_prepared_report_preview", None):
                    expected = format_report_preview(reason, description, link, body)
                self.assertEqual(format_report_preview(reason, description, link, body), expected)

    def test_preserves_custom_formatter(self) -> None:
        class CustomDescription(str):
            __slots__ = ()

            @type_override
            def __format__(self, spec: str) -> str:
                assert spec == ""
                return "custom formatted description"

        self.assertIn(
            "**Other**. custom formatted description",
            format_report_preview("Other", CustomDescription("unused"), "original", "quoted"),
        )


class ReportConfirmationRustTest(SimpleTestCase):
    def test_localized_prepared_content_keeps_exact_placeholders(self) -> None:
        native = message_report._format_prepared_report_confirmation
        if native is None:
            self.skipTest("Rust report confirmation is unavailable")
        templates = (
            "You reported [a message]({message_url}) for {reason}.",
            "{reason} ← {message_url}: {reason}",
            "{{{message_url}}} {{reason}} {reason}",
            "بدون جای‌گذاری",
            "{reason}\n{message_url}",
        )
        values = ("", "سلام", "{reason}", "İΣ", "🙂", "\ntext")
        for template, link, reason in product(templates, values, values):
            with patch.object(message_report, "_", return_value=template):
                self.assertEqual(
                    format_report_confirmation(link, reason),
                    template.format(message_url=link, reason=reason.lower()),
                )

    def test_other_python_template_semantics_are_preserved(self) -> None:
        with patch.object(message_report, "_", return_value="{reason!r} {message_url:>6}"):
            self.assertEqual(format_report_confirmation("لینک", "Other"), "'other'   لینک")
        with (
            patch.object(message_report, "_", return_value="{unknown}"),
            self.assertRaises(KeyError),
        ):
            format_report_confirmation("link", "Other")
        with patch.object(message_report, "_", return_value="{reason} {message_url}"):
            self.assertEqual(format_report_confirmation("\ud800", "OTHER"), "other \ud800")


class ReportHeadingRustTest(SimpleTestCase):
    def test_native_heading_and_original_label_preserve_text(self) -> None:
        native = message_report._format_prepared_report_heading
        if native is None:
            self.skipTest("Rust report heading is unavailable")
        templates = (
            "{reporting_user_mention} ← {reported_user_mention} {reported_message_date_sent}",
            "{recipient_user} {recipient_user} {{{reported_message_date_sent}}}",
            "{list_of_direct_message_recipients}",
            "پیام اصلی: {channel_message_link}",
            "[پیام اصلی]({direct_message_link})",
            "{{}} {{recipient_user}}",
        )

        values = ("", "سلام", "🙂", "{now}", "e\u0301")
        for template, first, second in product(templates, values, values):
            fields = {
                "reporting_user_mention": first,
                "reported_user_mention": second,
                "reported_message_date_sent": "2026-11-27 / fa",
                "recipient_user": first,
                "list_of_direct_message_recipients": second,
                "channel_message_link": first,
                "direct_message_link": second,
            }
            expected = template.format(**fields)
            self.assertEqual(native(template, fields), expected)
            self.assertEqual(format_report_heading(template, **fields), expected)

    def test_moderation_topic_uses_the_same_translated_title(self) -> None:
        native = message_report._format_prepared_report_heading
        if native is None:
            self.skipTest("Rust report heading is unavailable")
        for language, fullname in product(
            ("en", "de", "fa"), ("", "Éowyn", "آزمایشی 🧪", "{fullname}", "e\u0301")
        ):
            with self.subTest(language=language, fullname=fullname), override(language):
                template = gettext("{fullname} moderation")
                expected = template.format(fullname=fullname)
                self.assertEqual(native(template, {"fullname": fullname}), expected)
                self.assertEqual(format_report_heading(template, fullname=fullname), expected)

    def test_python_semantics_for_other_format_directives(self) -> None:
        self.assertEqual(format_report_heading("{user!r:>5}", user="x"), "  'x'")
        self.assertEqual(format_report_heading("{user}", user="\ud800"), "\ud800")
        with self.assertRaises(KeyError):
            format_report_heading("{missing}", user="x")

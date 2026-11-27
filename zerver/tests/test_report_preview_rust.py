from itertools import product
from unittest.mock import patch

from django.test import SimpleTestCase
from django.utils.translation import gettext_lazy, override
from typing_extensions import override as type_override

from zerver.lib import message_report
from zerver.lib.message_report import format_report_confirmation, format_report_preview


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

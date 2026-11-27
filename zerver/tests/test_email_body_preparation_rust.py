from email.message import EmailMessage
from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.lib import email_mirror as gateway
from zerver.lib.email_mirror_helpers import ZulipEmailForwardUserError


class EmailBodyPreparationTest(SimpleTestCase):
    def test_plain_html_preference_and_missing_body_warning(self) -> None:
        message = EmailMessage()
        message.set_content("test")
        with (
            patch.object(gateway, "extract_plaintext_body", return_value="متن") as plain,
            patch.object(gateway, "extract_html_body", return_value="HTML") as html,
        ):
            self.assertEqual(gateway.extract_body(message, include_quotes=True), "متن")
            plain.assert_called_once_with(message, True)
            html.assert_called_once_with(message, True)
            self.assertEqual(gateway.extract_body(message, prefer_text=False), "HTML")
            html.return_value = ""
            self.assertEqual(gateway.extract_body(message, prefer_text=False), "متن")
            plain.return_value = ""
            with self.assertRaisesRegex(ZulipEmailForwardUserError, "no nonempty body"):
                gateway.extract_body(message)
            plain.return_value = html.return_value = None
            with (
                self.assertLogs(gateway.logger, "WARNING") as logs,
                self.assertRaisesRegex(ZulipEmailForwardUserError, "Unable to find"),
            ):
                gateway.extract_body(message)
            self.assertIn("text/plain", logs.output[0])

    def test_footer_filter_keeps_ambiguous_and_unicode_body(self) -> None:
        for text, expected in (
            ("  first\n\u00a0-- \nfooter", "first"),
            ("first\n--\nambiguous\n--\nstays", "first\n--\nambiguous\n--\nstays"),
            ("first\n---\nnot a footer", "first\n---\nnot a footer"),
        ):
            with self.subTest(text=text):
                with patch.object(gateway, "_filter_prepared_mirrored_email_footer", None):
                    self.assertEqual(gateway.filter_footer(text), expected)
                self.assertEqual(gateway.filter_footer(text), expected)

    def test_mime_body_uses_first_matching_part(self) -> None:
        mail = EmailMessage()
        mail.add_alternative("اول", subtype="plain")
        mail.add_alternative("<p>HTML</p>", subtype="html")
        mail.add_alternative("second", subtype="plain")
        self.assertEqual(gateway.get_message_part_by_type(mail, "text/plain"), "اول\n")
        self.assertEqual(gateway.get_message_part_by_type(mail, "text/html"), "<p>HTML</p>\n")
        self.assertIsNone(gateway.get_message_part_by_type(mail, "text/calendar"))

    def test_mime_charset_unknown_and_unspecified_use_same_ascii(self) -> None:
        for charset in (None, "invalid-fixture-charset", "iso-8859-1"):
            with self.subTest(charset=charset):
                mail = EmailMessage()
                mail.set_type("text/plain")
                mail["Content-Transfer-Encoding"] = "base64"
                mail.set_payload("Yf9i")
                if charset is not None:
                    mail.set_param("charset", charset)
                expected = "aÿb" if charset == "iso-8859-1" else "ab"
                self.assertEqual(gateway.get_message_part_by_type(mail, "text/plain"), expected)

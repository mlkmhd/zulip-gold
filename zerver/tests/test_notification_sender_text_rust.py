from itertools import product
from unittest.mock import patch

from django.test import SimpleTestCase
from django.utils.translation import override

from zerver.lib import email_notifications as app


class NotificationSenderTextRustTest(SimpleTestCase):
    def test_localized_service_names_match_reference(self) -> None:
        native = app._format_prepared_notification_sender
        if native is None:
            self.skipTest("Rust notification sender text unavailable")
        for language, installation_name in product(
            ("en", "de", "fa"), ("", "شبکهٔ آزمایش 🧪", "é", "{service_name}", "Formal, Inc.")
        ):
            with (
                self.subTest(language=language, installation_name=installation_name),
                override(language),
            ):
                with patch.object(app, "_format_prepared_notification_sender", None):
                    expected = app._notification_sender_text(installation_name)
                with patch.object(
                    app, "_format_prepared_notification_sender", wraps=native
                ) as render:
                    self.assertEqual(app._notification_sender_text(installation_name), expected)
                    render.assert_called_once()
                    self.assertEqual(native(*render.call_args.args), expected)

    def test_keeps_special_python_formatting(self) -> None:
        with patch.object(app, "_", return_value="{service_name!r}"):
            self.assertEqual(app._notification_sender_text("نام"), "'نام'")
        with patch.object(app, "_", return_value="{service_name}"):
            self.assertEqual(app._notification_sender_text("\ud800"), "\ud800")

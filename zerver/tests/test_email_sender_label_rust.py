from types import SimpleNamespace
from typing import cast
from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.lib import email_notifications as app
from zerver.models import Message, Recipient


class EmailSenderLabelRustTest(SimpleTestCase):
    def test_labels_and_lazy_recipient_lookup_match_python(self) -> None:
        backend = app._rust_email_sender_blocks
        if not callable(getattr(backend, "select_prepared_email_sender_label", None)):
            self.skipTest("Rust email sender label unavailable")

        for recipient_type in (Recipient.STREAM, Recipient.DIRECT_MESSAGE_GROUP, 0):
            for size in (0, 1, 2, 3, 5):
                for name in ("", "اهورا & <🙂>", "\ud800"):
                    recipient = SimpleNamespace(type=recipient_type)
                    sender = SimpleNamespace(full_name=name)
                    message = cast(Message, SimpleNamespace(recipient=recipient, sender=sender))
                    result = []
                    for selected in (backend, None):
                        with (
                            patch.object(app, "_rust_email_sender_blocks", selected),
                            patch.object(
                                app, "get_display_recipient", return_value=[None] * size
                            ) as lookup,
                        ):
                            result.append(app._email_sender_label(message))
                            if recipient_type == Recipient.DIRECT_MESSAGE_GROUP:
                                lookup.assert_called_once_with(recipient)
                            else:
                                lookup.assert_not_called()
                    self.assertEqual(result[0], result[1])
                    if recipient_type == Recipient.STREAM or (
                        recipient_type == Recipient.DIRECT_MESSAGE_GROUP and size > 2
                    ):
                        self.assertIs(result[0], name)
                    else:
                        self.assertEqual(result[0], "")

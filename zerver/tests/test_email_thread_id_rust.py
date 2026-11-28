import base64
from itertools import product
from unittest.mock import patch

from django.test import SimpleTestCase
from typing_extensions import override

from zerver.lib import email_notifications as app
from zerver.models import Recipient


class EmailThreadIdRustTest(SimpleTestCase):
    def test_thread_ids_match_reference(self) -> None:
        native = app._format_prepared_email_thread_id
        if native is None:
            self.skipTest("Rust email thread IDs unavailable")
        topics = ("", "ABC", "ΟΔΥΣΣΕΎΣ", "İ ẞ", "تست @ 🐙", "é", "e\u0301", "=\r\n.")
        for recipient_id, topic in product((0, 1, 2**31 - 1), (None, *topics)):
            with self.subTest(recipient_id=recipient_id, topic=topic):
                recipient_type = (
                    Recipient.DIRECT_MESSAGE_GROUP if topic is None else Recipient.STREAM
                )
                if topic is None:
                    suffix = ""
                else:
                    suffix = "." + base64.b64encode(topic.lower().encode("utf-8")).decode("ascii")
                expected = f"<{recipient_id}{suffix}@example.test>"
                with (
                    self.settings(EXTERNAL_HOST_WITHOUT_PORT="example.test"),
                    patch.object(app, "_format_prepared_email_thread_id", wraps=native) as render,
                ):
                    self.assertEqual(
                        app.prepare_synthetic_root_message_id(
                            recipient_type, recipient_id, topic_name=topic
                        ),
                        expected,
                    )
                    render.assert_called_once_with(recipient_id, topic, "example.test")
                    self.assertEqual(native(*render.call_args.args), expected)

    def test_legacy_unsupported_inputs(self) -> None:
        class Topic(str):
            __slots__ = ()

            @override
            def lower(self) -> str:
                return "custom"

        with self.settings(EXTERNAL_HOST_WITHOUT_PORT="example.test"):
            self.assertEqual(
                app.prepare_synthetic_root_message_id(
                    Recipient.STREAM, 7, topic_name=Topic("other")
                ),
                "<7.Y3VzdG9t@example.test>",
            )
            self.assertEqual(
                app.prepare_synthetic_root_message_id(Recipient.DIRECT_MESSAGE_GROUP, 2**80),
                f"<{2**80}@example.test>",
            )
            with self.assertRaises(AssertionError):
                app.prepare_synthetic_root_message_id(Recipient.STREAM, 7)
            with self.assertRaises(UnicodeEncodeError):
                app.prepare_synthetic_root_message_id(Recipient.STREAM, 7, topic_name="\ud800")

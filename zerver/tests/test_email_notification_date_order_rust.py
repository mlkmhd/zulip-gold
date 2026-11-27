from datetime import datetime, timedelta, timezone
from unittest.mock import patch
from zoneinfo import ZoneInfo

from django.test import SimpleTestCase

from zerver.lib import email_notifications
from zerver.models import Message


class EmailNotificationDateOrderRustTest(SimpleTestCase):
    def test_loaded_utc_order_keeps_in_place_stable_ties_and_microseconds(self) -> None:
        backend = email_notifications._rust_email_date_order
        if backend is None:
            self.skipTest("Rust notification date ordering unavailable")
        base = datetime(2026, 11, 27, 12, tzinfo=timezone.utc)
        for dates in (
            [],
            [base],
            [base + timedelta(microseconds=offset) for offset in (7, 1, -1, 1, -2, 7, 0)],
            [
                datetime.max.replace(tzinfo=timezone.utc),
                base,
                datetime.min.replace(tzinfo=timezone.utc),
            ],
        ):
            messages = [Message(id=index, date_sent=date) for index, date in enumerate(dates)]
            expected = list(messages)
            with patch.object(email_notifications, "_rust_email_date_order", None):
                email_notifications._order_notification_messages(expected)
            with patch.object(
                backend,
                "order_prepared_notification_dates",
                wraps=backend.order_prepared_notification_dates,
            ) as witness:
                email_notifications._order_notification_messages(messages)
            witness.assert_called_once_with(dates)
            self.assertEqual(
                [id(message) for message in messages], [id(message) for message in expected]
            )

    def test_non_utc_dates_keep_python_comparison(self) -> None:
        backend = email_notifications._rust_email_date_order
        zone = ZoneInfo("America/New_York")
        dates = [
            datetime(2026, 11, 1, 1, 15, tzinfo=zone, fold=1),
            datetime(2026, 11, 1, 1, 15, tzinfo=zone, fold=0),
            datetime(2026, 11, 1, 5, 30, tzinfo=timezone(timedelta(0), "Zulu")),
        ]
        if backend is not None:
            self.assertIsNone(backend.order_prepared_notification_dates(dates))
        messages = [Message(id=index, date_sent=date) for index, date in enumerate(dates)]
        expected = sorted(messages, key=lambda message: message.date_sent)
        email_notifications._order_notification_messages(messages)
        self.assertEqual(messages, expected)

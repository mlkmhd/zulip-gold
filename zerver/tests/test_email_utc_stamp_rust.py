import sys
from datetime import datetime
from itertools import product
from unittest.mock import patch
from zoneinfo import ZoneInfo

from django.test import SimpleTestCase

from zerver.lib import email_notifications


class EmailUtcStampRustTest(SimpleTestCase):
    def test_canonical_stamps_match_reference_and_timezone_fold(self) -> None:
        backend = email_notifications._rust_email_utc_stamp
        if backend is None or sys.version_info < (3, 11):
            self.skipTest("Native canonical ISO timestamp parsing requires Python 3.11")
        dates = (
            "0001-01-01T00:00:00",
            "2024-02-29T23:59:59",
            "2025-11-02T05:30:00",
            "2025-11-02T06:30:00",
            "9999-12-31T23:59:59",
        )
        for base, frac, suffix in product(dates, ("", ".1", ".012", ".123456"), ("Z", "+00:00")):
            stamp = f"{base}{frac}{suffix}"
            expected = datetime.fromisoformat(stamp)
            self.assertEqual(backend.parse_prepared_email_utc_stamp(stamp, datetime), expected)
            self.assertEqual(email_notifications._parse_email_display_stamp(stamp), expected)
        ny = ZoneInfo("America/New_York")
        first = email_notifications._parse_email_display_stamp("2025-11-02T05:30:00Z")
        second = email_notifications._parse_email_display_stamp("2025-11-02T06:30:00Z")
        self.assertEqual((first.astimezone(ny).fold, second.astimezone(ny).fold), (0, 1))

    def test_noncanonical_and_invalid_stamps_keep_reference(self) -> None:
        for stamp in (
            "2026-01-01T12:00:00-07:00",
            "2026-01-01 12:00:00+00:00",
            "2026-01-01T12:00:00",
            "2026-01-01T12:00:00.1234567+00:00",
        ):
            self.assertEqual(
                email_notifications._parse_email_display_stamp(stamp), datetime.fromisoformat(stamp)
            )
        invalid = ("2025-02-29T08:00:00+00:00", "2025-01-01T25:00:00+00:00", "malformed")
        for stamp in invalid:
            with (
                patch.object(email_notifications, "_rust_email_utc_stamp", None),
                self.assertRaises(ValueError) as expected,
            ):
                email_notifications._parse_email_display_stamp(stamp)
            with self.assertRaises(ValueError) as actual:
                email_notifications._parse_email_display_stamp(stamp)
            self.assertEqual(str(actual.exception), str(expected.exception))

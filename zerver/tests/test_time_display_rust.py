from datetime import datetime, timedelta, timezone, tzinfo
from importlib import import_module
from unittest import TestCase
from unittest.mock import Mock, patch
from zoneinfo import ZoneInfo

from typing_extensions import override

from zerver.lib import timestamp


class TimeDisplayRustTest(TestCase):
    def test_prepared_fixed_display(self) -> None:
        try:
            module = import_module("_zulip_backend")
            wrap = module.wrap_global_time_display
            gmt = module.format_gmt_display_name
        except (ImportError, AttributeError):
            self.skipTest("Rust time display helpers are not available")

        self.assertEqual(
            wrap("2001-02-03T04:05:06+07:08:09.123456"),
            "<time:2001-02-03T04:05:06+07:08:09.123456>",
        )
        self.assertEqual(wrap("مثال 🌐"), "<time:مثال 🌐>")
        self.assertEqual(gmt("+", 0, 0), "GMT+00:00")
        self.assertEqual(gmt("-", 7, 8), "GMT-07:08")
        self.assertEqual(gmt("-", 0, 0), "GMT-00:00")
        self.assertEqual(gmt("+", 23, 59), "GMT+23:59")
        self.assertIs(type(gmt("+", 23, 59)), str)

        class Derived(str):
            __slots__ = ()

        if getattr(module, "TIME_DISPLAY_API", None) == 1:
            text = "".join(map(chr, range(0xD800, 0xE000))) + "\0🌐"
            self.assertEqual(wrap(text), f"<time:{text}>")
        for invalid in (Derived("x"), 4, b"abc", None):
            self.assertIsNone(wrap(invalid))
        for args in (
            ("", 0, 0),
            (Derived("+"), 0, 0),
            ("+", 7, 60),
            ("-", -1, 59),
            ("-", 24, 0),
            ("+", False, 0),
            ("+", 2**90, 0),
        ):
            self.assertIsNone(gmt(*args))

    def test_global_time_uses_original_iso_preparation_and_format_semantics(self) -> None:
        native = timestamp._rust_wrap_global_time_display
        spy = Mock(wraps=native) if native is not None else None

        class Rendered(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                if format_spec != "":
                    raise ValueError("not the original interpolation")
                return "\ud800مثال 🌐"

        class ExampleDatetime(datetime):
            @override
            def isoformat(self, sep: str = "T", timespec: str = "auto") -> str:
                if (sep, timespec) != ("T", "seconds"):
                    raise ValueError("not the original ISO call")
                return Rendered("must retain the original __format__ behavior")

        dt = datetime(2001, 2, 3, 4, 5, 6, 987654, tzinfo=timezone(timedelta(seconds=1)))
        derived = ExampleDatetime(2001, 2, 3, tzinfo=timezone.utc)
        with (
            patch.object(timestamp, "_rust_format_fixed_offset_global_time", None),
            patch.object(timestamp, "_rust_wrap_global_time_display", spy),
        ):
            self.assertEqual(
                timestamp.datetime_to_global_time(dt), "<time:2001-02-03T04:05:06+00:00:01>"
            )
            if spy is not None:
                spy.assert_called_once_with("2001-02-03T04:05:06+00:00:01")
                spy.reset_mock()
            self.assertEqual(timestamp.datetime_to_global_time(derived), "<time:\ud800مثال 🌐>")
            if spy is not None:
                spy.assert_called_once()
                self.assertIs(type(spy.call_args.args[0]), Rendered)
                spy.reset_mock()
            with self.assertRaises(timestamp.TimeZoneMissingError):
                timestamp.datetime_to_global_time(datetime(2001, 2, 3))  # noqa: DTZ001
            if spy is not None:
                spy.assert_not_called()

    def test_gmt_formatting_is_after_validation_and_for_fixed_offsets_only(self) -> None:
        native = timestamp._rust_format_gmt_display_name
        spy = Mock(wraps=native) if native is not None else None
        dt = datetime(2001, 2, 3, 4, 5, 6, tzinfo=timezone(-timedelta(hours=7, minutes=8)))
        named = dt.replace(tzinfo=ZoneInfo("America/Los_Angeles"))
        fractional = dt.replace(tzinfo=timezone(timedelta(seconds=1)))
        with (
            patch.object(timestamp, "_rust_format_icu_gmt_offset", None),
            patch.object(timestamp, "_rust_format_gmt_display_name", spy),
            patch.object(
                timestamp, "get_icu_time_zone", wraps=timestamp.get_icu_time_zone
            ) as get_zone,
        ):
            self.assertEqual(
                timestamp.format_datetime_to_string(dt, True), "Sat, Feb 3, 2001, 04:05 GMT-7:08"
            )
            get_zone.assert_called_once_with("GMT-07:08")
            if spy is not None:
                spy.assert_called_once_with("-", 7, 8)
                spy.reset_mock()
            get_zone.reset_mock()
            self.assertEqual(
                timestamp.format_datetime_to_string(named, True), "Sat, Feb 3, 2001, 04:05 PST"
            )
            get_zone.assert_called_once_with("America/Los_Angeles")
            get_zone.reset_mock()
            with self.assertRaises(AssertionError):
                timestamp.format_datetime_to_string(fractional, True)
            get_zone.assert_not_called()
            if spy is not None:
                spy.assert_not_called()

    def test_each_decline_uses_the_original_f_strings(self) -> None:
        dt = datetime(2001, 2, 3, 4, 5, 6, tzinfo=timezone(timedelta(hours=7, minutes=8)))
        with (
            patch.object(timestamp, "_rust_format_fixed_offset_global_time", None),
            patch.object(timestamp, "_rust_wrap_global_time_display", return_value=None) as wrap,
            patch.object(timestamp, "_rust_format_icu_gmt_offset", None),
            patch.object(timestamp, "_rust_format_gmt_display_name", return_value=None) as gmt,
            patch.object(
                timestamp, "get_icu_time_zone", wraps=timestamp.get_icu_time_zone
            ) as get_zone,
        ):
            self.assertEqual(
                timestamp.datetime_to_global_time(dt), "<time:2001-02-03T04:05:06+07:08>"
            )
            self.assertEqual(
                timestamp.format_datetime_to_string(dt, True), "Sat, Feb 3, 2001, 04:05 GMT+7:08"
            )
        wrap.assert_called_once_with("2001-02-03T04:05:06+07:08")
        gmt.assert_called_once_with("+", 7, 8)
        get_zone.assert_called_once_with("GMT+07:08")

    def test_stock_utc_display_uses_rust_and_keeps_python_seconds_precision(self) -> None:
        native = timestamp._rust_format_utc_global_time
        if native is None:
            self.skipTest("No prepared UTC display ABI")
        cases = (
            datetime(1, 1, 1, tzinfo=timezone.utc),
            datetime(1600, 2, 29, 0, 0, 0, 999999, tzinfo=timezone.utc),
            datetime(1970, 1, 1, 23, 59, 59, 500000, tzinfo=timezone.utc, fold=1),
            datetime(9999, 12, 31, 23, 59, 59, 999999, tzinfo=timezone.utc),
        )
        for value in cases:
            expected = f"<time:{value.isoformat(timespec='seconds')}>"
            with patch.object(timestamp, "_rust_format_utc_global_time", None):
                self.assertEqual(timestamp.datetime_to_global_time(value), expected)
            with patch.object(timestamp, "_rust_format_utc_global_time", wraps=native) as dispatch:
                self.assertEqual(timestamp.datetime_to_global_time(value), expected)
                dispatch.assert_called_once_with(
                    (value.year, value.month, value.day, value.hour, value.minute, value.second)
                )
        for invalid in (
            (0, 1, 1, 0, 0, 0),
            (1900, 2, 29, 1, 2, 3),
            (2000, 1, 1, 1, 2, 60),
            (True, 1, 1, 0, 0, 0),
            (2000, 1, 1, 0, 0),
        ):
            self.assertIsNone(native(invalid))
        named = cases[2].replace(tzinfo=ZoneInfo("UTC"))
        fractional = cases[2].replace(tzinfo=timezone(timedelta(microseconds=1)))
        with (
            patch.object(timestamp, "_rust_format_fixed_offset_global_time", None),
            patch.object(timestamp, "_rust_format_utc_global_time", side_effect=AssertionError),
        ):
            for value in (named, fractional):
                self.assertEqual(
                    timestamp.datetime_to_global_time(value),
                    f"<time:{value.isoformat(timespec='seconds')}>",
                )

    def test_fixed_offset_display_preserves_seconds_and_microseconds(self) -> None:
        native = timestamp._rust_format_fixed_offset_global_time
        if native is None:
            self.skipTest("No prepared fixed-offset display ABI")
        for signed_micros in (
            -86_399_999_999,
            -25_680_000_000,
            -60_000_001,
            -1_000_000,
            -1,
            0,
            1,
            1_000_000,
            60_000_001,
            25_680_000_000,
            86_399_999_999,
        ):
            zone = timezone(timedelta(microseconds=signed_micros), "test-fixed")
            dt = datetime(2000, 2, 29, 4, 5, 6, 999999, tzinfo=zone)
            expected = f"<time:{dt.isoformat(timespec='seconds')}>"
            with patch.object(timestamp, "_rust_format_fixed_offset_global_time", None):
                self.assertEqual(timestamp.datetime_to_global_time(dt), expected)
            with patch.object(
                timestamp, "_rust_format_fixed_offset_global_time", wraps=native
            ) as render:
                self.assertEqual(timestamp.datetime_to_global_time(dt), expected)
                render.assert_called_once_with((2000, 2, 29, 4, 5, 6), signed_micros)
        for invalid in (-86_400_000_000, 86_400_000_000, True, 2**70):
            self.assertIsNone(native((2000, 2, 29, 4, 5, 6), invalid))

    def test_zoneinfo_display_keeps_fold_and_historical_offsets(self) -> None:
        native = timestamp._rust_format_fixed_offset_global_time
        if native is None:
            self.skipTest("No prepared offset display ABI")
        los_angeles = ZoneInfo("America/Los_Angeles")
        lord_howe = ZoneInfo("Australia/Lord_Howe")
        paris = ZoneInfo("Europe/Paris")
        cases = (
            datetime(2025, 11, 2, 1, 30, tzinfo=los_angeles, fold=0),
            datetime(2025, 11, 2, 1, 30, tzinfo=los_angeles, fold=1),
            datetime(2025, 3, 9, 2, 30, tzinfo=los_angeles, fold=0),
            datetime(2025, 3, 9, 2, 30, tzinfo=los_angeles, fold=1),
            datetime(2025, 4, 6, 1, 40, tzinfo=lord_howe, fold=0),
            datetime(2025, 4, 6, 1, 40, tzinfo=lord_howe, fold=1),
            datetime(1890, 1, 1, 0, 0, 5, tzinfo=paris),
            datetime(2000, 1, 1, tzinfo=ZoneInfo("UTC")),
        )
        for value in cases:
            expected = f"<time:{value.isoformat(timespec='seconds')}>"
            with patch.object(timestamp, "_rust_format_fixed_offset_global_time", None):
                self.assertEqual(timestamp.datetime_to_global_time(value), expected)
            with patch.object(
                timestamp, "_rust_format_fixed_offset_global_time", wraps=native
            ) as render:
                self.assertEqual(timestamp.datetime_to_global_time(value), expected)
                render.assert_called_once()
        self.assertNotEqual(
            timestamp.datetime_to_global_time(cases[0]),
            timestamp.datetime_to_global_time(cases[1]),
        )

    def test_custom_tzinfo_keeps_original_iso_callback(self) -> None:
        class CustomZone(tzinfo):
            @override
            def utcoffset(self, dt: datetime | None) -> timedelta:
                return timedelta(hours=-1, seconds=-7)

            @override
            def dst(self, dt: datetime | None) -> timedelta | None:
                return None

            @override
            def tzname(self, dt: datetime | None) -> str:
                return "custom"

        dt = datetime(2000, 2, 29, 4, 5, 6, tzinfo=CustomZone())
        with patch.object(
            timestamp, "_rust_format_fixed_offset_global_time", side_effect=AssertionError
        ):
            self.assertEqual(
                timestamp.datetime_to_global_time(dt), "<time:2000-02-29T04:05:06-01:00:07>"
            )

    def test_intl_gmt_offset_passes_same_zone_to_icu(self) -> None:
        native = timestamp._rust_format_icu_gmt_offset
        if native is None:
            self.skipTest("No prepared ICU GMT offset ABI")
        for minutes in (-1439, -428, -1, 0, 1, 428, 1439):
            dt = datetime(2000, 2, 29, 4, 5, 6, tzinfo=timezone(timedelta(minutes=minutes)))
            with patch.object(timestamp, "_rust_format_icu_gmt_offset", None):
                expected = timestamp.format_datetime_to_string(dt, True)
            with (
                patch.object(timestamp, "_rust_format_icu_gmt_offset", wraps=native) as render,
                patch.object(
                    timestamp, "get_icu_time_zone", wraps=timestamp.get_icu_time_zone
                ) as icu_zone,
            ):
                self.assertEqual(timestamp.format_datetime_to_string(dt, True), expected)
                render.assert_called_once_with(minutes * 60)
                hours, rest = divmod(abs(minutes), 60)
                sign = "-" if minutes < 0 else "+"
                icu_zone.assert_called_once_with(f"GMT{sign}{hours:02}:{rest:02}")
        for invalid in (-86_400, 86_400, 1, -59, True, 2**70):
            self.assertIsNone(native(invalid))
        for delta in (timedelta(seconds=1), timedelta(microseconds=1)):
            dt = datetime(2000, 2, 29, 4, 5, 6, tzinfo=timezone(delta))
            with self.assertRaises(AssertionError):
                timestamp.format_datetime_to_string(dt, True)

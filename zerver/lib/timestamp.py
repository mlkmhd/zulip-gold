from datetime import datetime, timedelta, timezone
from functools import cache
from zoneinfo import ZoneInfo

import icu
from django.utils.translation import get_language

from zerver.lib.native_backend import load_native_contract

try:
    _rust_time_display = load_native_contract("ZULIP_RUST_TIME_DISPLAY", "TIME_DISPLAY_API")
except ImportError:
    _rust_time_display = None

_rust_wrap_global_time_display = getattr(_rust_time_display, "wrap_global_time_display", None)
_rust_format_gmt_display_name = getattr(_rust_time_display, "format_gmt_display_name", None)
_rust_format_icu_gmt_offset = getattr(_rust_time_display, "format_prepared_icu_gmt_offset", None)
_rust_format_utc_global_time = getattr(_rust_time_display, "format_prepared_utc_global_time", None)
_rust_format_unix_global_time = getattr(
    _rust_time_display, "format_prepared_unix_global_time", None
)
_rust_format_fixed_offset_global_time = getattr(
    _rust_time_display, "format_prepared_fixed_offset_global_time", None
)

try:
    _rust_utc_floor = load_native_contract(
        "ZULIP_RUST_ANALYTICS_TIME_BUCKETS", "ANALYTICS_TIME_BUCKETS_API"
    )
except ImportError:
    _rust_utc_floor = None
_make_prepared_utc_floor = getattr(_rust_utc_floor, "make_prepared_utc_floor", None)
_make_prepared_utc_ceiling = getattr(_rust_utc_floor, "make_prepared_utc_ceiling", None)
_convert_prepared_utc = getattr(_rust_utc_floor, "convert_prepared_utc", None)


_rust_datetime_to_epoch = load_native_contract(
    "ZULIP_RUST_PREPARED_DATETIME_TO_EPOCH", "PREPARED_DATETIME_TO_EPOCH_API"
)
_prepared_datetime_to_epoch = getattr(_rust_datetime_to_epoch, "prepared_datetime_to_epoch", None)
_rust_epoch_to_datetime = load_native_contract(
    "ZULIP_RUST_PREPARED_EPOCH_TO_DATETIME", "PREPARED_EPOCH_TO_DATETIME_API"
)
_prepared_epoch_to_datetime = getattr(_rust_epoch_to_datetime, "prepared_epoch_to_datetime", None)
_REFERENCE_FLOAT = float
_REFERENCE_DATETIME_CLASS = datetime
_REFERENCE_TIMEZONE_CLASS = timezone
_REFERENCE_INT = int


class TimeZoneNotUTCError(Exception):
    pass


class TimeZoneMissingError(Exception):
    pass


def verify_UTC(dt: datetime) -> None:
    if dt.tzinfo is None or dt.tzinfo.utcoffset(dt) != timezone.utc.utcoffset(dt):
        raise TimeZoneNotUTCError(f"Datetime {dt} does not have a UTC time zone.")


def convert_to_UTC(dt: datetime) -> datetime:
    if _convert_prepared_utc is not None:
        return _convert_prepared_utc(dt, timezone.utc)
    if dt.tzinfo is None:
        return dt.replace(tzinfo=timezone.utc)
    return dt.astimezone(timezone.utc)


def floor_to_hour(dt: datetime) -> datetime:
    verify_UTC(dt)
    if _make_prepared_utc_floor is not None and type(dt) is datetime:
        return _make_prepared_utc_floor(dt, datetime, timezone.utc, False)
    return datetime(*dt.timetuple()[:4], tzinfo=timezone.utc)


def floor_to_day(dt: datetime) -> datetime:
    verify_UTC(dt)
    if _make_prepared_utc_floor is not None and type(dt) is datetime:
        return _make_prepared_utc_floor(dt, datetime, timezone.utc, True)
    return datetime(*dt.timetuple()[:3], tzinfo=timezone.utc)


def ceiling_to_hour(dt: datetime) -> datetime:
    if _make_prepared_utc_ceiling is not None:
        return _make_prepared_utc_ceiling(dt, floor_to_hour, timedelta, False)
    floor = floor_to_hour(dt)
    if floor == dt:
        return floor
    return floor + timedelta(hours=1)


def ceiling_to_day(dt: datetime) -> datetime:
    if _make_prepared_utc_ceiling is not None:
        return _make_prepared_utc_ceiling(dt, floor_to_day, timedelta, True)
    floor = floor_to_day(dt)
    if floor == dt:
        return floor
    return floor + timedelta(days=1)


def timestamp_to_datetime(timestamp: float) -> datetime:
    if (
        _prepared_epoch_to_datetime is not None
        and datetime is _REFERENCE_DATETIME_CLASS
        and type(timestamp) is float
        and float is _REFERENCE_FLOAT
    ):
        return _prepared_epoch_to_datetime(timestamp, datetime, timezone.utc)
    return datetime.fromtimestamp(float(timestamp), tz=timezone.utc)


def datetime_to_timestamp(dt: datetime) -> int:
    verify_UTC(dt)
    if (
        _prepared_datetime_to_epoch is not None
        and type(dt) is _REFERENCE_DATETIME_CLASS
        and int is _REFERENCE_INT
    ):
        result = _prepared_datetime_to_epoch(dt)
        if result is not None:
            return result
    return int(dt.timestamp())


def datetime_to_global_time(dt: datetime) -> str:
    zone = dt.tzinfo
    if zone is None:
        raise TimeZoneMissingError(f"Datetime {dt} does not have a time zone.")
    if type(dt) is _REFERENCE_DATETIME_CLASS:
        if _rust_format_utc_global_time is not None and zone is _REFERENCE_TIMEZONE_CLASS.utc:
            result = _rust_format_utc_global_time(
                (dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second)
            )
            if result is not None:
                return result
        elif (
            _rust_format_fixed_offset_global_time is not None
            and (type(zone) is _REFERENCE_TIMEZONE_CLASS or type(zone) is ZoneInfo)
            and zone is not _REFERENCE_TIMEZONE_CLASS.utc
        ):
            # Python's tzdata rules still resolve the civil-time offset,
            # including folds, gaps and historical sub-minute offsets.
            offset = zone.utcoffset(dt)
            if offset is not None:
                offset_micros = (
                    offset.days * 86_400 + offset.seconds
                ) * 1_000_000 + offset.microseconds
                result = _rust_format_fixed_offset_global_time(
                    (dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second), offset_micros
                )
                if result is not None:
                    return result
    iso_text = dt.isoformat(timespec="seconds")
    if _rust_wrap_global_time_display is not None:
        result = _rust_wrap_global_time_display(iso_text)
        if result is not None:
            return result
    return f"<time:{iso_text}>"


def _try_format_unix_global_time(seconds: int) -> str | None:
    if (
        _rust_format_unix_global_time is not None
        and datetime is _REFERENCE_DATETIME_CLASS
        and timezone is _REFERENCE_TIMEZONE_CLASS
    ):
        return _rust_format_unix_global_time(seconds)
    return None


def format_utc_global_time_from_epoch(seconds: int) -> str:
    result = _try_format_unix_global_time(seconds)
    if result is not None:
        return result
    return datetime_to_global_time(datetime.fromtimestamp(seconds, timezone.utc))


def format_utc_global_time_from_timestamp(value: float) -> str:
    # All whole seconds in datetime's supported range are exactly representable
    # as float. Other inputs keep timestamp_to_datetime's coercion and rounding.
    if type(value) is _REFERENCE_INT and float is _REFERENCE_FLOAT:
        result = _try_format_unix_global_time(value)
        if result is not None:
            return result
    return datetime_to_global_time(timestamp_to_datetime(value))


@cache
def get_date_time_pattern_generator(language: str) -> icu.DateTimePatternGenerator:
    return icu.DateTimePatternGenerator.createInstance(icu.Locale(language))


@cache
def get_icu_time_zone(time_zone: str) -> icu.TimeZone:
    return icu.TimeZone.createTimeZone(time_zone)


@cache
def get_date_time_format(language: str, use_twenty_four_hour_time: bool) -> icu.SimpleDateFormat:
    skeleton = f"yMMMEd{'H' if use_twenty_four_hour_time else 'h'}mz"
    pattern = get_date_time_pattern_generator(language).getBestPattern(skeleton)
    return icu.SimpleDateFormat(pattern, icu.Locale(language))


def format_datetime_to_string(dt: datetime, use_twenty_four_hour_time: bool) -> str:
    assert dt.tzinfo is not None
    time_zone = getattr(dt.tzinfo, "key", None)
    if time_zone is None:
        offset = dt.tzinfo.utcoffset(dt)
        assert offset is not None
        if (
            _rust_format_icu_gmt_offset is not None
            and type(offset) is timedelta
            and offset.microseconds == 0
        ):
            time_zone = _rust_format_icu_gmt_offset(offset.days * 86_400 + offset.seconds)
        if time_zone is None:
            sign = "-" if offset < timedelta(0) else "+"
            hours, rest = divmod(abs(offset), timedelta(hours=1))
            minutes, rest = divmod(rest, timedelta(minutes=1))
            assert rest == timedelta(0)
            if _rust_format_gmt_display_name is not None:
                time_zone = _rust_format_gmt_display_name(sign, hours, minutes)
            if time_zone is None:
                time_zone = f"GMT{sign}{hours:02}:{minutes:02}"
    language = get_language()
    calendar = icu.Calendar.createInstance(get_icu_time_zone(time_zone), icu.Locale(language))
    calendar.setTime(dt)
    return get_date_time_format(language, use_twenty_four_hour_time).format(calendar)

from datetime import datetime, timedelta, timezone
from types import SimpleNamespace
from unittest import TestCase
from unittest.mock import Mock, patch

from django.core.management import call_command

from analytics.lib.counts import CountStat
from analytics.management.commands import check_analytics_state as check


class AnalyticsFillDiagnosticsRustTest(TestCase):
    def setUp(self) -> None:
        self.fill = datetime(2026, 1, 1, tzinfo=timezone.utc)

    def next_state(
        self,
        rows: list[tuple[str, str, datetime | None]],
        elapsed: list[timedelta],
        *,
        realms: bool = True,
    ) -> tuple[tuple[str, str, str], int]:
        stats = {
            name: SimpleNamespace(frequency=frequency, last_successful_fill=Mock(return_value=last))
            for name, frequency, last in rows
        }
        times = [self.fill + age for age in elapsed]
        with (
            patch.object(check.Realm.objects, "exists", return_value=realms),
            patch.object(check, "ALL_COUNT_STATS", stats),
            patch.object(check, "installation_epoch", return_value=self.fill),
            patch.object(check, "timezone_now", side_effect=times) as now,
            patch.object(check, "atomic_nagios_write") as write,
        ):
            call_command("check_analytics_state")
            write.assert_called_once()
            return write.call_args.args, now.call_count

    def test_strict_cutoffs_use_microseconds_for_hourly_and_daily(self) -> None:
        fn = check._classify_fill_lag
        spy = Mock(wraps=fn) if fn is not None else None
        for period, warning, critical in (
            (CountStat.HOUR, timedelta(minutes=90), timedelta(minutes=150)),
            (CountStat.DAY, timedelta(hours=26), timedelta(hours=50)),
        ):
            for age, expected in (
                (timedelta(days=-1), "ok"),
                (warning, "ok"),
                (warning + timedelta(microseconds=1), "warning"),
                (critical, "warning"),
                (critical + timedelta(microseconds=1), "critical"),
            ):
                rows = [("نمونه", period, self.fill)]
                with self.subTest(period=period, age=age):
                    with (
                        patch.object(check, "_classify_fill_lag", None),
                        patch.object(check, "_summarize_fill_lag", None),
                    ):
                        reference = self.next_state(rows, [age])
                    with patch.object(check, "_classify_fill_lag", spy):
                        actual = self.next_state(rows, [age])
                    self.assertEqual(actual, reference)
                    self.assertEqual(actual[0][1], expected)
        if spy is not None:
            self.assertEqual(spy.call_count, 10)

    def test_order_and_empty_warning_sentence_are_preserved(self) -> None:
        rows = [
            ("z", CountStat.HOUR, self.fill),
            ("بحرانی", CountStat.DAY, None),
            ("a", CountStat.HOUR, self.fill),
        ]
        expected = "Missed filling z, a once. Missed filling بحرانی at least twice."
        self.assertEqual(
            self.next_state(rows, [timedelta(hours=h) for h in (2, 52, 2)]),
            (("check-analytics-state", "critical", expected), 3),
        )
        self.assertEqual(
            self.next_state(rows[1:2], [timedelta(hours=52)])[0][2],
            "Missed filling  once. Missed filling بحرانی at least twice.",
        )

    def test_empty_invalid_zone_and_misaligned_time_do_not_classify(self) -> None:
        rows = [("invalid", CountStat.HOUR, self.fill.replace(tzinfo=None))]
        with patch.object(check, "_classify_fill_lag") as native:
            self.assertEqual(self.next_state(rows, [], realms=False)[0][1], "ok")
            self.assertEqual(self.next_state([], [])[0][2], "FillState looks fine.")
            self.assertEqual(
                self.next_state(rows, []),
                (("check-analytics-state", "critical", "FillState not in UTC for invalid"), 0),
            )
            rows = [("invalid", CountStat.DAY, self.fill + timedelta(hours=1))]
            self.assertEqual(self.next_state(rows, [])[0][1], "critical")
            native.assert_not_called()

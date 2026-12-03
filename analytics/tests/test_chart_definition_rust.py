from unittest import TestCase
from unittest.mock import patch

from analytics.views import stats


class AnalyticsChartDefinitionRustTest(TestCase):
    def test_native_matches_each_reference_definition(self) -> None:
        backend = stats._describe_analytics_chart
        if backend is None:
            self.skipTest("Rust chart definitions are not available")
        names = [
            "number_of_humans",
            "messages_sent_over_time",
            "messages_sent_by_message_type",
            "messages_sent_by_client",
            "messages_read_over_time",
            "messages_sent_by_stream",
            "unknown",
            "",
            "نمودار",
            "\ud800",
        ]
        for name in names:
            with self.subTest(name=ascii(name)):
                with patch.object(stats, "_describe_analytics_chart", None):
                    reference = stats._chart_definition(name)
                self.assertEqual(backend(name), reference)
                self.assertEqual(stats._chart_definition(name), reference)

    def test_chart_definition_preserves_different_series_families(self) -> None:
        self.assertEqual(
            stats._chart_definition("number_of_humans"),
            (
                "aggregate",
                "none",
                True,
                [
                    ("1day_actives::day", [(None, "_1day")]),
                    ("realm_active_humans::day", [(None, "_15day")]),
                    ("active_users_audit:is_bot:day", [("false", "all_time")]),
                ],
            ),
        )
        self.assertEqual(
            stats._chart_definition("messages_sent_by_client"),
            ("user", "clients", False, [("messages_sent:client:day", [])]),
        )
        self.assertEqual(
            stats._chart_definition("messages_sent_by_stream"),
            (
                "stream",
                "none",
                True,
                [("messages_in_stream:is_bot:day", [("false", "human"), ("true", "bot")])],
            ),
        )
        self.assertIsNone(stats._chart_definition("not_a_chart"))

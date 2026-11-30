from collections.abc import Iterator
from typing import Any
from unittest.mock import patch

import orjson

from analytics.views import stats
from zerver.lib.test_classes import ZulipTestCase


class ChartPayloadRustTest(ZulipTestCase):
    def test_merges_prepared_series_before_calling_label_order(self) -> None:
        native = stats._finish_prepared_analytics_chart_payload
        if native is None:
            self.skipTest("Native chart payload assembler is unavailable")

        def render() -> tuple[bytes, list[str]]:
            calls = []

            def everyone() -> Iterator[dict[str, list[int]]]:
                calls.append("first")
                yield {"سلام": [1], "group": []}
                calls.append("replace")
                yield {"سلام": [2], "last": [5]}

            def sorter(data: dict[str, Any]) -> list[str]:
                calls.append("sort")
                self.assertEqual(list(data), ["end_times", "frequency", "everyone", "user"])
                self.assertEqual(list(data["everyone"]), ["سلام", "group", "last"])
                self.assertEqual(data["everyone"]["سلام"], [2])
                self.assertEqual(data["user"], {})
                return []

            data: dict[str, Any] = {"end_times": [0, 1], "frequency": "day"}
            stats._fill_chart_payload(data, [("everyone", everyone()), ("user", [])], sorter)
            self.assertEqual(data["display_order"], [])
            return orjson.dumps(data), calls

        with patch.object(stats, "_finish_prepared_analytics_chart_payload", None):
            expected = render()
        with patch.object(
            stats, "_finish_prepared_analytics_chart_payload", wraps=native
        ) as assemble:
            actual = render()
        assemble.assert_called_once()
        self.assertEqual(actual, expected)
        self.assertEqual(actual[1], ["first", "replace", "sort"])

    def test_no_sort_preserves_null_and_absence_of_user_series(self) -> None:
        data: dict[str, Any] = {"end_times": [], "frequency": "hour"}
        stats._fill_chart_payload(data, [("everyone", [])], None)
        self.assertEqual(
            list(data.items()),
            [("end_times", []), ("frequency", "hour"), ("everyone", {}), ("display_order", None)],
        )

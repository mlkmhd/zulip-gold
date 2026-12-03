from dataclasses import replace
from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.grafana import view


class GrafanaCurrentDisplayRustTest(TestCase):
    def test_renders_in_order_with_or_without_optional_sections(self) -> None:
        default = view.PreparedCurrentGrafanaAlert(
            "firing",
            "هشدار✨",
            True,
            "<time:2026-01-01T00:00:00Z>",
            None,
            [("order2", "ب"), ("order1", "الف")],
            [],
            "older values",
            [("note", "🐚")],
            "https://generator.test",
            "https://silence.test",
            "https://img.test",
        )
        cases = [
            default,
            replace(default, status="resolved", has_name=False, end="finished", topic_label="id"),
            replace(default, values=[("structured", "{1: None}")], value_string=None),
            replace(
                default,
                labels=[],
                value_string=None,
                annotations=[],
                generator=None,
                silence=None,
                image=None,
            ),
            replace(default, annotations=[("surrogate", "\ud800")]),
        ]
        for alert in cases:
            with self.subTest(alert=alert):
                with patch.object(view, "_render_prepared_grafana_current", None):
                    reference = view._render_current_alert(alert)
                self.assertEqual(view._render_current_alert(alert), reference)
        topic, body = view._render_current_alert(default)
        self.assertEqual(topic, "[هشدار✨]")
        self.assertLess(body.index("order2"), body.index("order1"))
        self.assertLess(body.index("Values:"), body.index("Annotations:"))
        self.assertTrue(body.endswith("[Image](https://img.test)\n"))

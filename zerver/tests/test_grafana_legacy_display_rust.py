from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.grafana import view


class GrafanaLegacyDisplayRustTest(TestCase):
    def test_native_legacy_body_matches_reference(self) -> None:
        for state in ("no_data", "paused", "alerting", "ok", "pending", "unknown"):
            for message, image in ((None, None), ("", ""), ("گزارش", "https://image.test")):
                alert = view.GrafanaLegacyAlert(
                    "عنوان", state, "آزمونe\u0301", "https://rule.test/"
                )
                for rows in ([], [("معیار", "None"), ("byte", "1.25")]):
                    with self.subTest(state=state, message=message, rows=rows):
                        with patch.object(view, "_render_prepared_grafana_legacy", None):
                            expected = view._render_legacy_alert_body(alert, rows, message, image)
                        self.assertEqual(
                            view._render_legacy_alert_body(alert, rows, message, image), expected
                        )

    def test_preserves_reference_whitespace_and_unencodable_strings(self) -> None:
        alert = view.GrafanaLegacyAlert("title", "ok", "rule\ud800", "https://rule.test")
        with patch.object(view, "_render_prepared_grafana_legacy", None):
            expected = view._render_legacy_alert_body(alert, [], "content\u001f", None)
        self.assertIn("rule\ud800", expected)
        self.assertTrue(expected.endswith("content"))
        self.assertEqual(view._render_legacy_alert_body(alert, [], "content\u001f", None), expected)
        alert.rule_name = "rule"
        self.assertTrue(
            view._render_legacy_alert_body(alert, [], "content\u001f", None).endswith("content")
        )

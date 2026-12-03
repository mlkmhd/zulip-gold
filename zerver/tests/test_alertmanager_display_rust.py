from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.alertmanager import view


class AlertmanagerDisplayRustTest(TestCase):
    def test_interleaved_topics_preserve_status_and_row_order(self) -> None:
        alerts = [
            ("الف", "resolved", "resolved 1"),
            ("ب", "firing", "other alert"),
            ("الف", "firing", "first"),
            ("الف", "resolved", "resolved 2"),
            ("الف", "firing", "second"),
            ("پ", "resolved", "done"),
        ]
        expected = [
            ("الف", ":alert: **FIRING**\n* first\n* second"),
            ("الف", ":squared_ok: **Resolved**\n* resolved 1\n* resolved 2"),
            ("ب", ":alert: **FIRING** other alert"),
            ("پ", ":squared_ok: **Resolved** done"),
        ]
        with patch.object(view, "_render_prepared_alertmanager_groups", None):
            self.assertEqual(view._render_alerts(alerts), expected)
        self.assertEqual(view._render_alerts(alerts), expected)
        self.assertEqual(view._render_alerts([]), [])

    def test_surrogate_uses_compatibility_output(self) -> None:
        self.assertEqual(
            view._render_alerts([("name\ud800", "resolved", "body\ud800")]),
            [("name\ud800", ":squared_ok: **Resolved** body\ud800")],
        )

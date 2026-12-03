from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.newrelic import view


class NewRelicNoticeRustTest(TestCase):
    def test_notice_keeps_optional_details_and_python_text(self) -> None:
        fields = {
            "url": "https://example.com/incident",
            "formatted_missing_fields": "\x60title\x60, \x60state\x60",
            "alert_policy": "آزمایش",
            "conditions": "",
            "total_incidents": "12345678909876543210123456",
            "time_created": "created",
            "priority_symbol": ":red_circle:",
            "title": "عنوان\ud800",
            "incident_url": "https://example.com/incident",
            "priority": "CRITICAL",
            "state": "ACTIVATED",
            "time_updated": "updated",
            "owner": "",
            "details": "\nجزئیات\n",
        }
        for kind in ("missing", "details", "incident"):
            with self.subTest(kind=kind):
                with patch.object(view, "_rust_render_newrelic_notice", None):
                    reference = view._render_notice(kind, fields)
                self.assertEqual(view._render_notice(kind, fields), reference)

from unittest.mock import patch

import orjson
from django.test import RequestFactory, SimpleTestCase, override_settings

from zerver.views.sentry import sentry_tunnel


@override_settings(SENTRY_FRONTEND_DSN="https://public@example.test/42")
class SentryTunnelTest(SimpleTestCase):
    def test_sends_event_with_request_ip(self) -> None:
        header = b'{"dsn":"https://public@example.test/42"}'
        item = b'{"type":"event"}'
        body = orjson.dumps({"message": "سلام", "user": {"id": 12}})
        request = RequestFactory().post(
            "/error_tracing",
            b"\n".join([header, item, body]),
            content_type="application/x-sentry-envelope",
            REMOTE_ADDR="192.0.2.1",
        )
        expected = orjson.dumps({"message": "سلام", "user": {"id": 12, "ip_address": "192.0.2.1"}})
        with patch("zerver.views.sentry.sentry_request") as send:
            response = sentry_tunnel(request)
        self.assertEqual(response.status_code, 200)
        send.assert_called_once_with(
            "https://example.test/api/42/envelope/", b"\n".join([header, item, expected, b""])
        )

    def test_retains_report_when_an_item_cannot_be_rewritten(self) -> None:
        report = b'{"dsn":"https://public@example.test/42"}\n{"type":"event"}\ninvalid'
        request = RequestFactory().post(
            "/error_tracing", report, content_type="application/x-sentry-envelope"
        )
        with patch("zerver.views.sentry.sentry_request") as send:
            response = sentry_tunnel(request)
        self.assertEqual(response.status_code, 200)
        send.assert_called_once_with("https://example.test/api/42/envelope/", report)

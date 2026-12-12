from django.test import SimpleTestCase

from zerver.lib.test_classes import WebhookTestCase
from zerver.webhooks.canarytoken.view import render_notice


class CanarytokensHookTests(WebhookTestCase):
    def test_canarytoken_new(self) -> None:
        expected_message = (
            "**:alert: Canarytoken has been triggered on <time:2020-06-09T14:04:39+00:00>!**\n\n"
            "Congrats! The newly saved webhook works \n\n"
            "[Manage this canarytoken](http://example.com/test/url/for/webhook)"
        )

        self.check_webhook(
            "canarytoken_new",
            "canarytoken alert",
            expected_message,
            content_type="application/x-www-form-urlencoded",
        )

    def test_canarytoken_real(self) -> None:
        expected_message = (
            "**:alert: Canarytoken has been triggered on <time:2020-06-09T14:04:47+00:00>!**\n\n"
            "Canarytoken example \n\n"
            "[Manage this canarytoken]"
            "(https://canarytokens.org/manage?token=foo&auth=bar)"
        )

        self.check_webhook(
            "canarytoken_real",
            "canarytoken alert",
            expected_message,
            content_type="application/x-www-form-urlencoded",
        )

    def test_canarytoken_with_specific_topic(self) -> None:
        self.url = self.build_webhook_url(topic="foo")
        expected_message = (
            "**:alert: Canarytoken has been triggered on <time:2020-06-09T14:04:47+00:00>!**\n\n"
            "Canarytoken example \n\n"
            "[Manage this canarytoken]"
            "(https://canarytokens.org/manage?token=foo&auth=bar)"
        )

        self.check_webhook(
            "canarytoken_real",
            "foo",
            expected_message,
            content_type="application/x-www-form-urlencoded",
        )


class CanarytokenDisplayTests(SimpleTestCase):
    def test_notice_keeps_memo_spacing_and_link_text(self) -> None:
        self.assertEqual(
            render_notice("<time:fixture>", "雪 {note}\n ", "https://example.test/مدیریت?a=1&b=2"),
            "**:alert: Canarytoken has been triggered on <time:fixture>!**\n\n"
            "雪 {note}\n  \n\n[Manage this canarytoken](https://example.test/مدیریت?a=1&b=2)",
        )

    def test_notice_keeps_python_only_code_points(self) -> None:
        self.assertEqual(
            render_notice("", "\ud800", ""),
            "**:alert: Canarytoken has been triggered on !**\n\n"
            "\ud800 \n\n[Manage this canarytoken]()",
        )

from django.test import SimpleTestCase
from typing_extensions import override

from zerver.lib.test_classes import WebhookTestCase
from zerver.webhooks.transifex.view import render_notice


class TransifexHookTests(WebhookTestCase):
    PROJECT = "project-title"
    LANGUAGE = "en"
    RESOURCE = "file"

    def test_transifex_reviewed_message(self) -> None:
        expected_topic_name = f"{self.PROJECT} in {self.LANGUAGE}"
        expected_message = f"Resource {self.RESOURCE} fully reviewed."
        self.url = self.build_webhook_url(
            event="review_completed",
            reviewed="100",
            project=self.PROJECT,
            language=self.LANGUAGE,
            resource=self.RESOURCE,
        )
        self.check_webhook("", expected_topic_name, expected_message)

    def test_transifex_translated_message(self) -> None:
        expected_topic_name = f"{self.PROJECT} in {self.LANGUAGE}"
        expected_message = f"Resource {self.RESOURCE} fully translated."
        self.url = self.build_webhook_url(
            event="translation_completed",
            translated="100",
            project=self.PROJECT,
            language=self.LANGUAGE,
            resource=self.RESOURCE,
        )
        self.check_webhook("", expected_topic_name, expected_message)

    @override
    def get_payload(self, fixture_name: str) -> dict[str, str]:
        return {}


class TransifexDisplayTests(SimpleTestCase):
    def test_notice_keeps_unicode_and_delimiters(self) -> None:
        self.assertEqual(
            render_notice("雪", "fa", "پرونده {x}", "translated"),
            ("雪 in fa", "Resource پرونده {x} fully translated."),
        )

    def test_notice_keeps_empty_values(self) -> None:
        self.assertEqual(render_notice("", "", "", "review"), (" in ", "Resource  fully reviewed."))

    def test_notice_preserves_python_only_unicode(self) -> None:
        self.assertEqual(
            render_notice("name\ud800", "fa", "file", "review"),
            ("name\ud800 in fa", "Resource file fully reviewed."),
        )

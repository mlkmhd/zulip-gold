# ruff: noqa: INP001
"""Verify the Slack import attachment display and fallback boundary."""

import json
import unittest

from _zulip_backend import prepare_slack_message_attachments


class SlackAttachmentParity(unittest.TestCase):
    def test_empty_unhandled_and_nullable_fields(self) -> None:
        payload = {
            "attachments": [
                {"title": None, "text": "   ", "fields": [dict(title=None, value="")], "ts": 0},
                {"blocks": [{"type": "rich_text"}, {"type": "actions"}]},
            ]
        }
        self.assertEqual(prepare_slack_message_attachments(json.dumps(payload)), ["", ""])

    def test_timestamps_keep_python_epoch_and_fraction_rules(self) -> None:
        payload = {
            "attachments": [{"ts": -1}, {"ts": "+5.1"}, {"ts": "-0.9"}, {"ts": 253402300799}]
        }
        self.assertEqual(
            prepare_slack_message_attachments(json.dumps(payload)),
            [
                "<time:1969-12-31T23:59:59+00:00>",
                "<time:1970-01-01T00:00:05+00:00>",
                "<time:1970-01-01T00:00:00+00:00>",
                "<time:9999-12-31T23:59:59+00:00>",
            ],
        )

    def test_preserves_legacy_url_and_invalid_type_fallback(self) -> None:
        for attachment in (
            {"title": "Unlinked", "title_link": "bad title URL"},
            {"image_url": "https://example.test/my image.png"},
            {"ts": "NaN"},
            {"fields": None},
        ):
            with self.subTest(attachment=attachment):
                self.assertIsNone(
                    prepare_slack_message_attachments(json.dumps({"attachments": [attachment]}))
                )

# ruff: noqa: INP001
"""Check Slack block formatting and the converter's fallback boundary."""

import json
import unittest

from _zulip_backend import prepare_slack_message_blocks


class SlackBlocksParity(unittest.TestCase):
    def test_rich_text_preserves_raw_text_and_preceding_blocks(self) -> None:
        message = {
            "text": "اصل پیام",
            "blocks": [
                {"type": "divider"},
                {"type": "rich_text"},
                {"type": "section", "text": {"type": "mrkdwn", "text": "Later section"}},
            ],
        }
        self.assertEqual(prepare_slack_message_blocks(json.dumps(message)), ["----", "اصل پیام"])

    def test_ignored_blocks_and_absent_blocks_keep_raw_text(self) -> None:
        self.assertEqual(prepare_slack_message_blocks('{"text":"raw"}'), ["raw"])
        self.assertEqual(
            prepare_slack_message_blocks('{"text":"raw","blocks":[{"type":"actions"}]}'),
            ["", "raw"],
        )

    def test_ambiguous_type_and_invalid_urls_fall_back(self) -> None:
        self.assertIsNone(
            prepare_slack_message_blocks('{"text":"raw","blocks":[{"type":"unknown"}]}')
        )
        for url in (
            "https://123/a",
            "https://a.com../a",
            "https://user@a.com/a",
            "https:///a.com/a",
        ):
            with self.subTest(url=url):
                message = {
                    "text": "raw",
                    "blocks": [{"type": "image", "alt_text": "image", "image_url": url}],
                }
                self.assertIsNone(prepare_slack_message_blocks(json.dumps(message)))

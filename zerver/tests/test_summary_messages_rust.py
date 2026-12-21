from typing import Any
from unittest.mock import patch

import orjson
from django.test import override_settings

from zerver.actions import message_summary
from zerver.lib import summary_provider
from zerver.lib.test_classes import ZulipTestCase


class SummaryMessagesRustTest(ZulipTestCase):
    def test_summary_prompt_and_credits_match_the_reference(self) -> None:
        if (
            summary_provider.native_summary_messages is None
            or summary_provider.native_summary_credits is None
        ):
            self.skipTest("Rust summary provider is not enabled")
        conversation = '[{"sender":"Sara","content":"آماده‌ است"}]'
        for size in (0, 1, 10, 19, 20, 30, 100):
            for channel, topic in ((None, None), ("", "بحث"), ("کار", "وضعیت")):
                args = conversation, size, channel, topic
                with patch.object(message_summary, "native_summary_messages", None):
                    expected = message_summary.build_summary_messages(*args)
                self.assertEqual(message_summary.build_summary_messages(*args), expected)
        with override_settings(INPUT_COST_PER_GIGATOKEN=9, OUTPUT_COST_PER_GIGATOKEN=12):
            for input_tokens, output_tokens in ((5, 2), (0, 0), (2**62, 1), (2**80, 2)):
                with patch.object(message_summary, "native_summary_credits", None):
                    expected_cost = message_summary.calculate_summary_credits(
                        input_tokens, output_tokens
                    )
                self.assertEqual(
                    message_summary.calculate_summary_credits(input_tokens, output_tokens),
                    expected_cost,
                )

    def test_summary_projection_preserves_order_and_excludes_other_fields(self) -> None:
        native = message_summary._project_prepared_summary_messages
        if native is None:
            self.skipTest("Native summary message projector is unavailable")
        messages: list[dict[str, Any]] = [
            {"content": "سلام 🙂\nnewline", "sender_full_name": "B", "id": 9},
            {"sender_full_name": "A", "content": "", "timestamp": 12},
            {"sender_full_name": "B", "content": "last", "unused": "extra metadata"},
        ]
        with patch.object(message_summary, "_project_prepared_summary_messages", None):
            expected = message_summary.format_zulip_messages_for_model(messages)
        with patch.object(
            message_summary, "_project_prepared_summary_messages", wraps=native
        ) as project:
            actual = message_summary.format_zulip_messages_for_model(messages)
        project.assert_called_once()
        self.assertEqual(actual, expected)
        decoded = orjson.loads(actual)
        self.assertEqual([list(row) for row in decoded], [["sender", "content"]] * 3)
        self.assertEqual([row["sender"] for row in decoded], ["B", "A", "B"])

    def test_missing_summary_content_preserves_error(self) -> None:
        with self.assertRaisesRegex(KeyError, "content"):
            message_summary.format_zulip_messages_for_model([{"sender_full_name": "A"}])

    def test_summary_receipts_preserve_duplicate_order_and_distinct_placeholders(self) -> None:
        native = message_summary._project_prepared_summary_receipts
        if native is None:
            self.skipTest("Native summary receipts are unavailable")
        rows: list[tuple[Any, ...]] = [(8, "ignored"), (3,), (8, None), (2**80,)]
        with patch.object(message_summary, "_project_prepared_summary_receipts", None):
            expected = message_summary._prepare_summary_receipts(rows)
        with patch.object(
            message_summary, "_project_prepared_summary_receipts", wraps=native
        ) as project:
            actual_ids, actual_flags = message_summary._prepare_summary_receipts(rows)
        project.assert_called_once()
        self.assertEqual((actual_ids, actual_flags), expected)
        self.assertEqual(list(actual_flags), [8, 3, 2**80])
        self.assertIsNot(actual_flags[8], actual_flags[3])
        self.assertEqual(message_summary._prepare_summary_receipts([]), ([], {}))
        with self.assertRaises(IndexError):
            message_summary._prepare_summary_receipts([()])

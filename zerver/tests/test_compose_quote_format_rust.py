from unittest import TestCase
from unittest.mock import patch

from zerver.lib import compose_reply as app


class ComposeQuoteFormatRustTest(TestCase):
    def test_final_render_preserves_exact_callback_order(self) -> None:
        call_order: list[str] = []

        def quote(content: str, max_length: int) -> str:
            call_order.append("quote")
            self.assertEqual((content, max_length), ("متن", 9))
            return "quoted"

        def reply(content: str, max_length: int, marker: str) -> str:
            call_order.append("reply")
            self.assertEqual((content, max_length, marker), ("answer", 12, app.TRUNCATION_MESSAGE))
            return "replied"

        with (
            patch.object(app, "truncate_quote_content", side_effect=quote),
            patch.object(app, "truncate_content", side_effect=reply),
        ):
            result = app._format_compose_quote(
                "answer", "متن", "context", "```", app.MaxContentLengths(12, 9)
            )
        self.assertEqual(call_order, ["quote", "reply"])
        self.assertEqual(result, "context\n```quote\nquoted\n```\nreplied")

    def test_real_channel_compose_invokes_both_native_stages(self) -> None:
        measure = app._measure_prepared_compose_quote
        format_quote = app._format_prepared_compose_quote
        if measure is None or format_quote is None:
            self.skipTest("requires the current native quote composition helpers")
        with (
            patch.object(app, "_measure_prepared_compose_quote", wraps=measure) as measured,
            patch.object(app, "_format_prepared_compose_quote", wraps=format_quote) as rendered,
        ):
            result = app.compose_quote_and_reply_for_channel_message(
                "reply", "quote", "sender", "#url", "#topic"
            )
        self.assertIn("quote", result)
        self.assertEqual(measured.call_count, 1)
        self.assertEqual(rendered.call_count, 1)

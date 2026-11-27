from itertools import product
from unittest.mock import patch

from django.test import SimpleTestCase
from django.utils.translation import override

from zerver.lib import compose_reply


class ComposeChannelContextRustTest(SimpleTestCase):
    def test_complete_quote_keeps_the_localized_context_and_fences(self) -> None:
        native = compose_reply._format_prepared_quote_context
        if native is None:
            self.skipTest("Rust prepared quote context unavailable")
        for language, quote, mention in product(
            ("en", "de", "fa"),
            ("first line", "```python\nprint(1)", " \n"),
            ("@_**Default**", "@_**مهدی🧪**"),
        ):
            with self.subTest(language=language, quote=quote, mention=mention), override(language):
                args = ("my reply", quote, mention, "https://example.test/#narrow/a", "#topic")
                with patch.object(compose_reply, "_format_prepared_quote_context", None):
                    expected = compose_reply.compose_quote_and_reply_for_channel_message(*args)
                with patch.object(
                    compose_reply, "_format_prepared_quote_context", wraps=native
                ) as witness:
                    actual = compose_reply.compose_quote_and_reply_for_channel_message(*args)
                self.assertEqual(actual, expected)
                if not quote.strip():
                    witness.assert_not_called()
                else:
                    witness.assert_called_once()
                    self.assertIsNotNone(native(*witness.call_args.args))

    def test_custom_template_and_surrogates_keep_python_formatting(self) -> None:
        custom = "{conversation_url!r}: {topic_pretty_link}/{user_silent_mention}"
        args = ("name\ud800", "url", "topic")
        with patch.object(compose_reply, "_format_prepared_quote_context", None):
            expected = compose_reply._format_channel_quote_context(*args)
        self.assertEqual(compose_reply._format_channel_quote_context(*args), expected)
        with patch.object(compose_reply, "CHANNEL_MESSAGE_QUOTE_CONTEXT", custom):
            self.assertEqual(
                compose_reply._format_channel_quote_context(*args), "'url': topic/name\ud800"
            )

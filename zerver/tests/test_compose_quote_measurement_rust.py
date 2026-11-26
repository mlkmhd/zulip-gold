from unittest import TestCase
from unittest.mock import patch

from zerver.lib import compose_reply as app


class ComposeQuoteMeasurementRustTest(TestCase):
    def test_actual_syntax_lengths_and_unicode_counts(self) -> None:
        reply, quote, context, fence = "ش📝", "a\nb", "context📝", "````"
        with patch.object(
            app,
            "get_measurements_for_quote_and_reply_content",
            return_value=app.MaxContentLengths(reply_content=4, quoted_content=5),
        ) as allocate:
            result = app._measure_compose_quote(reply, quote, context, fence)
        allocate.assert_called_once_with(
            reply_content_length=2,
            quote_content_length=3,
            template_syntax_length=len("context📝\n````quote\n\n````\n"),
        )
        self.assertEqual(result, app.MaxContentLengths(reply_content=4, quoted_content=5))

    def test_template_errors_precede_allocation(self) -> None:
        with (
            patch.object(app, "MESSAGE_QUOTE_BODY", "{absent}"),
            patch.object(app, "get_measurements_for_quote_and_reply_content") as allocate,
            self.assertRaisesRegex(KeyError, "absent"),
        ):
            app._measure_compose_quote("reply", "quote", "context", "```")
        allocate.assert_not_called()

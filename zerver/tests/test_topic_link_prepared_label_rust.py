from unittest import TestCase
from unittest.mock import call, patch

from zerver.lib import topic_link_util as app
from zerver.models import Message


class TopicLinkPreparedLabelRustTest(TestCase):
    def test_exact_always_escapes_channel_before_topic(self) -> None:
        with patch.object(
            app, "escape_invalid_stream_topic_characters", side_effect=["one", "two"]
        ) as escape:
            self.assertEqual(app.get_message_link_label("stream", "", 0), "#one > two @ 💬")
        self.assertEqual(
            escape.call_args_list, [call("stream"), call(Message.EMPTY_TOPIC_FALLBACK_NAME)]
        )

    def test_topic_and_message_absence_remain_distinct(self) -> None:
        self.assertEqual(app.get_message_link_label("abc&"), "#abc&amp;")
        self.assertEqual(app.get_message_link_label("abc&", "ش", 0), "#abc&amp; > ش @ 💬")

    def test_prepared_syntax_matches_compact_and_escaped_links(self) -> None:
        for channel, topic in [("خانه", "بحث"), ("dev[ops]", "بحث"), ("خانه", "موضوع & دیگر")]:
            with self.subTest(channel=channel, topic=topic):

                def links(channel: str, topic: str) -> tuple[str, str, str]:
                    return (
                        app.get_stream_link_syntax(3, channel),
                        app.get_stream_topic_link_syntax(3, channel, topic, with_message_id=99),
                        app.get_message_link_syntax(3, channel, topic, 99),
                    )

                with patch.object(app, "_render_prepared_topic_link_syntax", None):
                    expected = links(channel, topic)
                self.assertEqual(links(channel, topic), expected)
        self.assertEqual(app.get_message_link_syntax(3, "خانه", "بحث", 99), "#**خانه>بحث@99**")

    def test_prepared_syntax_reuses_fallback_once_even_when_it_returns_none(self) -> None:
        with (
            patch.object(app, "topic_link_needs_fallback_markdown_link", return_value=True) as gate,
            patch.object(app, "get_fallback_markdown_link", return_value=None) as fallback,
        ):
            self.assertIsNone(app.get_stream_topic_link_syntax(3, "a", "b", with_message_id=99))
        gate.assert_called_once_with("a", "b")
        fallback.assert_called_once_with(3, "a", "b", with_message_id=99)

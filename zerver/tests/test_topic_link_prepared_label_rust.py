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

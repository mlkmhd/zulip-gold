from unittest import TestCase
from unittest.mock import patch

from zerver.lib import topic_link_util as app


class TopicLinkMarkdownFallbackRustTest(TestCase):
    def test_order_and_explicit_zero_ids_are_retained(self) -> None:
        steps: list[str] = []

        def channel(channel_id: int, channel_name: str) -> str:
            steps.append("channel")
            self.assertEqual((channel_id, channel_name), (12, "channel"))
            return "channel-slug"

        def topic(title: str) -> str:
            steps.append("topic")
            self.assertEqual(title, "")
            return "topic-encoded"

        def label(channel_name: str, topic_name: str | None, message_id: int | None) -> str:
            steps.append("label")
            self.assertEqual((channel_name, topic_name, message_id), ("channel", "", 0))
            return "📝"

        with (
            patch.object(app, "encode_channel", side_effect=channel),
            patch.object(app, "encode_hash_component", side_effect=topic),
            patch.object(app, "get_message_link_label", side_effect=label),
        ):
            link = app.get_fallback_markdown_link(12, "channel", "", 0, with_message_id=0)
        self.assertEqual(
            link, "[📝](#narrow/channel/channel-slug/topic/topic-encoded/with/0/near/0)"
        )
        self.assertEqual(steps, ["channel", "topic", "label"])

    def test_all_three_stages_reached_by_real_channel_message_link(self) -> None:
        native = app._render_prepared_topic_markdown_fallback
        label = app._render_prepared_topic_link_label
        recognition = app._native_topic_link_has_breaking_syntax
        if native is None or label is None or recognition is None:
            self.skipTest("requires the current prepared channel and topic link helpers")
        with (
            patch.object(app, "_render_prepared_topic_markdown_fallback", wraps=native) as render,
            patch.object(app, "_render_prepared_topic_link_label", wraps=label) as render_label,
            patch.object(
                app, "_native_topic_link_has_breaking_syntax", wraps=recognition
            ) as detect,
        ):
            actual = app.get_message_link_syntax(12, "a&b", "موضوع", 9)
        self.assertIn("a&amp;b", actual)
        self.assertIn("/near/9", actual)
        self.assertEqual(render.call_count, 1)
        self.assertEqual(render_label.call_count, 1)
        self.assertEqual(detect.call_count, 1)

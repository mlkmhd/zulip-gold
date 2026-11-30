from itertools import product
from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.actions import user_topics
from zerver.models import UserTopic


class UserTopicEventRustTest(SimpleTestCase):
    def test_legacy_muted_topics_preserve_empty_and_ordered_values(self) -> None:
        cases: list[list[list[str | int]]] = [
            [],
            [["Scotland", "گفتگو", 0], ["Denmark", "", 2147483648], ["Scotland", "e\u0301", 5]],
        ]
        for rows in cases:
            with self.subTest(rows=rows):
                event = user_topics.build_muted_topics_event(rows)
                with patch.object(user_topics, "_build_prepared_muted_topics_event", None):
                    expected = user_topics.build_muted_topics_event(rows)
                self.assertEqual(event.model_fields_set, expected.model_fields_set)
                self.assertEqual(event.model_dump_json(), expected.model_dump_json())
                self.assertEqual(event.model_dump(), {"type": "muted_topics", "muted_topics": rows})

    def test_prepared_topic_uses_the_same_fields_and_values(self) -> None:
        if not callable(user_topics._build_prepared_user_topic_event):
            self.skipTest("Native user-topic event contract is unavailable")

        for topic, updated, visibility in product(
            ("", "گفتگو", "e\u0301"),
            (-1, 0, 2147483648),
            (
                UserTopic.VisibilityPolicy.INHERIT,
                UserTopic.VisibilityPolicy.MUTED,
                UserTopic.VisibilityPolicy.UNMUTED,
                UserTopic.VisibilityPolicy.FOLLOWED,
            ),
        ):
            with self.subTest(topic=topic, updated=updated, visibility=visibility):
                with patch.object(user_topics, "_build_prepared_user_topic_event", None):
                    expected = user_topics.build_user_topic_event(73, topic, updated, visibility)
                actual = user_topics.build_user_topic_event(73, topic, updated, visibility)
                self.assertEqual(actual.model_fields_set, expected.model_fields_set)
                self.assertEqual(
                    list(actual.model_dump().items()),
                    list(expected.model_dump().items()),
                )

    def test_empty_general_chat_topic_is_not_replaced(self) -> None:
        event = user_topics.build_user_topic_event(73, "", 0, UserTopic.VisibilityPolicy.INHERIT)
        self.assertEqual(
            event.model_dump(),
            {
                "type": "user_topic",
                "stream_id": 73,
                "topic_name": "",
                "last_updated": 0,
                "visibility_policy": UserTopic.VisibilityPolicy.INHERIT,
            },
        )

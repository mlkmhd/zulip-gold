from itertools import product
from unittest.mock import patch

from django.test import SimpleTestCase
from typing_extensions import override

from zerver.lib import topic


class MessageTopicFieldRustTest(SimpleTestCase):
    def test_exact_dict_precedence_and_identity(self) -> None:
        native = topic._select_prepared_message_topic_field
        if native is None:
            self.skipTest("Rust message topic field selection unavailable")
        values = ("", "موضوع فارسی 🐙", "legacy", None, False, 0, object())
        for current, legacy in product(values, repeat=2):
            with self.subTest(current=current, legacy=legacy):
                for message, expected in (
                    ({"topic": current, topic.TOPIC_NAME: legacy}, current),
                    ({"topic": current}, current),
                    ({topic.TOPIC_NAME: legacy}, legacy),
                ):
                    with patch.object(
                        topic, "_select_prepared_message_topic_field", wraps=native
                    ) as select:
                        self.assertIs(topic.get_topic_from_message_info(message), expected)
                        select.assert_called_once_with(message)

    def test_missing_field_preserves_error(self) -> None:
        with self.assertRaises(KeyError) as error:
            topic.get_topic_from_message_info({})
        self.assertEqual(error.exception.args, (topic.TOPIC_NAME,))

    def test_dict_subclass_preserves_lookup_order(self) -> None:
        events = []

        class LegacyMessage(dict[str, str]):
            @override
            def __contains__(self, key: object, /) -> bool:
                events.append(("contains", key))
                return False

            @override
            def __getitem__(self, key: str, /) -> str:
                events.append(("get", key))
                return "alternate topic"

        with patch.object(topic, "_select_prepared_message_topic_field") as select:
            self.assertEqual(
                topic.get_topic_from_message_info(LegacyMessage(topic="unused")),
                "alternate topic",
            )
            select.assert_not_called()
        self.assertEqual(events, [("contains", "topic"), ("get", topic.TOPIC_NAME)])

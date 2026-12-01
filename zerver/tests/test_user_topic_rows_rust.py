from unittest import TestCase
from unittest.mock import Mock

from zerver.lib import user_topics


class UserTopicRowsRustTest(TestCase):
    def test_projected_topic_tuple_keeps_timestamp_argument_and_keys(self) -> None:
        render = user_topics._render_projected_user_topic_rows
        if not callable(render):
            self.skipTest("requires the current native topic tuple projection")
        original = object()
        timestamp = Mock(return_value=42)
        self.assertEqual(render(iter(()), False, timestamp), [])
        self.assertIsNone(render(iter([(42,)]), False, timestamp))
        timestamp.assert_not_called()
        for include_name in (False, True):
            timestamp.reset_mock()
            values = (21, "ش", original, 1)
            rows = iter([(*values, "چ")]) if include_name else iter([values])
            expected: dict[str, int | str] = {
                "stream_id": 21,
                "topic_name": "ش",
                "visibility_policy": 1,
                "last_updated": 42,
            }
            if include_name:
                expected["stream__name"] = "چ"
            actual = render(rows, include_name, timestamp)
            self.assertEqual(actual, [expected])
            self.assertEqual(list(actual[0]), list(expected))
            timestamp.assert_called_once_with(original)

    def test_topic_fields_and_timestamp_callback_are_unchanged(self) -> None:
        render = user_topics._render_prepared_user_topic_rows
        if render is None:
            self.skipTest("requires current native topic-setting presentation")
        values = {
            "stream_id": 21,
            "stream__name": "ش",
            "topic_name": "",
            "visibility_policy": 1,
            "last_updated": object(),
        }
        timestamp = Mock(return_value=42.0)
        rows = render(iter([values]), True, timestamp)
        self.assertEqual(
            rows,
            [
                {
                    "stream_id": 21,
                    "topic_name": "",
                    "visibility_policy": 1,
                    "last_updated": 42.0,
                    "stream__name": "ش",
                }
            ],
        )
        timestamp.assert_called_once_with(values["last_updated"])

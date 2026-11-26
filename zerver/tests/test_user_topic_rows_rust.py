from unittest import TestCase
from unittest.mock import Mock

from zerver.lib import user_topics


class UserTopicRowsRustTest(TestCase):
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

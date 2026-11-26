from unittest import TestCase
from unittest.mock import patch

from zerver.lib import user_topics


class MutedTopicRowsRustTest(TestCase):
    def test_ordered_legacy_list_keeps_empty_name_and_duplicate_rows(self) -> None:
        rows = [
            {"stream__name": "ش", "topic_name": "", "last_updated": 7},
            {"stream__name": "ش", "topic_name": "", "last_updated": 7},
            {"stream__name": "other", "topic_name": "one", "last_updated": 1},
        ]
        with patch.object(user_topics, "get_user_topics", return_value=rows):
            with patch.object(user_topics, "_render_prepared_muted_topic_rows", None):
                reference = user_topics.get_topic_mutes(user_profile=None)  # type: ignore[arg-type]
            result = user_topics.get_topic_mutes(user_profile=None)  # type: ignore[arg-type]
        self.assertEqual(result, reference)
        self.assertEqual(result, [["ش", "", 7], ["ش", "", 7], ["other", "one", 1]])
        self.assertIsNot(result[0], result[1])

    def test_new_contract_is_used_for_muted_topic_rows(self) -> None:
        native = user_topics._render_prepared_muted_topic_rows
        if native is None:
            self.skipTest("requires the current native muted-topic presentation")
        with (
            patch.object(user_topics, "get_user_topics", return_value=[]),
            patch.object(user_topics, "_render_prepared_muted_topic_rows", wraps=native) as render,
        ):
            self.assertEqual(user_topics.get_topic_mutes(user_profile=None), [])  # type: ignore[arg-type]
        render.assert_called_once_with([])

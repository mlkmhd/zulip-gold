from unittest.mock import patch

from zerver.lib import native_personal_replay
from zerver.lib.events import apply_event
from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.topic import maybe_rename_general_chat_to_empty_topic
from zerver.models import Message, UserTopic


class UserTopicReplayRustTest(ZulipTestCase):
    def apply_topic(self, state: dict[str, object], event: dict[str, object]) -> None:
        apply_event(
            self.example_user("hamlet"),
            state=state,
            event=event,
            client_gravatar=False,
            slim_presence=False,
            include_subscribers=False,
            linkifier_url_template=False,
            user_list_incomplete=False,
            include_deactivated_groups=False,
        )

    def test_append_fields_order_duplicates_and_original_list_identity(self) -> None:
        candidate = native_personal_replay._user_topic_backend
        if candidate is None:
            self.skipTest("Native user-topic replay is unavailable")
        initial: list[dict[str, object]] = []
        reference: list[dict[str, object]] = []
        state: dict[str, object] = {"user_topics": initial}
        event: dict[str, object] = {
            "type": "user_topic",
            "id": 99,
            "last_updated": 10,
            "visibility_policy": int(UserTopic.VisibilityPolicy.FOLLOWED),
            "topic_name": "گفتگو",
            "stream_id": 42,
        }
        with patch.object(native_personal_replay, "_user_topic_backend", None):
            for _ in range(2):
                self.apply_topic({"user_topics": reference}, event)
        with patch.object(
            candidate, "apply_user_topic_event", wraps=candidate.apply_user_topic_event
        ) as native:
            for _ in range(2):
                self.apply_topic(state, event)
        self.assertEqual(native.call_count, 2)
        self.assertIs(state["user_topics"], initial)
        self.assertEqual(initial, reference)
        self.assert_length(initial, 2)
        self.assertIsNot(initial[0], initial[1])
        self.assertEqual(
            list(initial[0]), ["stream_id", "topic_name", "visibility_policy", "last_updated"]
        )

    def test_inherit_removes_only_first_normalized_match(self) -> None:
        initial = [
            {"stream_id": 7, "topic_name": ""},
            {"stream_id": 42, "topic_name": "", "last_updated": 1},
            {"stream_id": 42, "topic_name": "", "last_updated": 2},
        ]
        other_stream, _first, second = initial
        state: dict[str, object] = {"user_topics": initial}
        event: dict[str, object] = {
            "type": "user_topic",
            "visibility_policy": int(UserTopic.VisibilityPolicy.INHERIT),
            "topic_name": Message.EMPTY_TOPIC_FALLBACK_NAME,
            "stream_id": 42,
        }
        self.apply_topic(state, event)
        self.assertIs(state["user_topics"], initial)
        self.assertEqual(initial, [other_stream, second])
        self.assertIs(initial[1], second)

    def test_malformed_data_declines_without_mutation_and_empty_is_noop(self) -> None:
        candidate = native_personal_replay._user_topic_backend
        if candidate is None:
            self.skipTest("Native user-topic replay is unavailable")
        event: dict[str, object] = {
            "type": "user_topic",
            "visibility_policy": int(UserTopic.VisibilityPolicy.INHERIT),
        }
        self.apply_topic({"user_topics": []}, event)
        initial = [{"stream_id": 42}]
        state: dict[str, object] = {"user_topics": initial}
        complete = {**event, "topic_name": "", "stream_id": 42}
        self.assertFalse(
            candidate.apply_user_topic_event(
                initial,
                complete,
                int(UserTopic.VisibilityPolicy.INHERIT),
                maybe_rename_general_chat_to_empty_topic,
            )
        )
        self.assertEqual(initial, [{"stream_id": 42}])
        with self.assertRaises(KeyError):
            self.apply_topic(state, complete)
        self.assertEqual(initial, [{"stream_id": 42}])

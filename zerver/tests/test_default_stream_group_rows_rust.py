from unittest.mock import patch

import orjson

from zerver.actions import default_streams
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import DefaultStreamGroup, streams


class DefaultStreamGroupRowsRustTest(ZulipTestCase):
    def test_native_group_list_prefetch_matches_existing_sort(self) -> None:
        native = default_streams._render_projected_default_stream_groups
        if not callable(native):
            self.skipTest("requires the current native default group list renderer")
        realm = self.example_user("iago").realm
        last = self.make_stream("z-last", realm=realm)
        first = self.make_stream("a-first", realm=realm)
        for name in ("آخر", "alpha", "Alpha"):
            group = DefaultStreamGroup.objects.create(realm=realm, name=name)
            group.streams.add(last, first)
        with (
            patch.object(default_streams, "_render_projected_default_stream_groups", None),
            self.assert_database_query_count(4),
        ):
            expected = default_streams.default_stream_groups_to_dicts_sorted(
                streams.get_default_stream_groups(realm)
            )
        with (
            patch.object(
                default_streams, "_render_projected_default_stream_groups", wraps=native
            ) as render,
            self.assert_database_query_count(2),
        ):
            actual = default_streams.default_stream_groups_to_dicts_sorted(
                streams.get_default_stream_groups(realm)
            )
        render.assert_called_once()
        self.assertEqual(orjson.dumps(actual), orjson.dumps(expected))
        self.assertEqual([row["name"] for row in actual], ["Alpha", "alpha", "آخر"])
        for row in actual:
            self.assertEqual(row["streams"], [first.id, last.id])

    def test_row_and_event_keep_query_order_and_empty_description(self) -> None:
        realm = self.example_user("iago").realm
        group = DefaultStreamGroup.objects.create(realm=realm, name="گروه", description="")
        last = self.make_stream("z-domain", realm=realm)
        first = self.make_stream("a-domain", realm=realm)
        group.streams.add(last, first)
        with (
            patch.object(streams, "_render_prepared_default_stream_group_row", None),
            self.assert_database_query_count(1),
        ):
            expected = group.to_dict()
        with self.assert_database_query_count(1):
            actual = group.to_dict()
        self.assertEqual(list(actual.items()), list(expected.items()))
        self.assertEqual(
            actual,
            {"name": "گروه", "id": group.id, "description": "", "streams": [first.id, last.id]},
        )

        with (
            patch.object(default_streams, "_build_prepared_default_stream_group_events", None),
            self.capture_send_event_calls(expected_num_events=1) as expected_events,
        ):
            default_streams.notify_default_stream_groups(realm)
        with self.capture_send_event_calls(expected_num_events=1) as actual_events:
            default_streams.notify_default_stream_groups(realm)
        self.assertEqual(actual_events, expected_events)
        self.assertIn(actual, actual_events[0]["event"]["default_stream_groups"])

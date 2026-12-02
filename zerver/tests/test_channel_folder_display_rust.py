import os
from datetime import datetime, timezone
from importlib import import_module
from unittest import TestCase
from unittest.mock import MagicMock, call, patch

from zerver.lib import channel_folders as display
from zerver.lib.native_backend import supports_default_rust_backend
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import ChannelFolder, Realm


def _row(row_id: int, key: int, *, archived: bool = False) -> ChannelFolder:
    return ChannelFolder(
        id=row_id,
        name=f"نمایش {row_id}",
        description="prepared",
        rendered_description="<p>prepared</p>",
        order=key,
        date_created=datetime(2025, 1, 2, tzinfo=timezone.utc),
        is_archived=archived,
    )


class ChannelFolderDisplayRustTest(TestCase):
    def test_stable_display_order(self) -> None:
        try:
            plan = import_module("_zulip_backend").plan_channel_folder_display_order
        except (ImportError, AttributeError):
            self.skipTest("Rust channel folder display ordering is not available")

        keys = [5, -1, 5, 1, -1, 0, 5]
        self.assertEqual(plan(keys), [1, 4, 5, 3, 0, 2, 6])
        self.assertEqual(keys, [5, -1, 5, 1, -1, 0, 5])
        self.assertEqual(plan([]), [])
        self.assertEqual(plan([-(2**63), 2**63 - 1]), [0, 1])
        self.assertEqual(plan([3, 3, 3]), [0, 1, 2])

        class Derived(int):
            pass

        for invalid in ((1,), [True], [2**63], [-(2**63) - 1], [Derived(2)], [3.0], [None]):
            self.assertIsNone(plan(invalid))

    def test_ranked_rows_are_stable_keep_identity_and_decline_unusual_keys(self) -> None:
        native = display._sort_prepared_channel_folder_rows
        if not callable(native):
            self.skipTest("Rust channel-folder row ordering is unavailable")

        rows = [
            display.get_channel_folder_data(_row(i, order))
            for i, order in ((30, 2), (10, -1), (20, 2), (11, -1))
        ]
        ordered = native(rows, display.ChannelFolderData, "order")
        for actual, index in zip(ordered, (1, 3, 0, 2), strict=True):
            self.assertIs(actual, rows[index])
        self.assertEqual([row.id for row in rows], [30, 10, 20, 11])
        self.assertEqual(
            native(rows, display.ChannelFolderData, "id"), sorted(rows, key=lambda row: row.id)
        )
        self.assertEqual(native([], display.ChannelFolderData, "order"), [])
        self.assertIsNone(native(rows, display.ChannelFolderData, "name"))
        self.assertIsNone(native(tuple(rows), display.ChannelFolderData, "order"))
        self.assertIsNone(native([object()], display.ChannelFolderData, "order"))

        rows[0].order = -(2**120)
        self.assertIsNone(native(rows, display.ChannelFolderData, "order"))
        with patch.object(display, "_rust_plan_channel_folder_display_order", None):
            self.assertIsNone(display._native_channel_folder_order_for_display(rows, "order"))

    @patch.object(display, "_sort_prepared_channel_folder_rows", None)
    def test_realm_read_preserves_archive_and_original_display_objects(self) -> None:
        realm = Realm()
        rows = [_row(30, -1), _row(10, 5), _row(20, -1), _row(11, 5, archived=True)]
        dtos = {row.id: display.get_channel_folder_data(row) for row in rows}
        queryset = MagicMock()
        queryset.exclude.return_value = rows[:3]
        queryset.__iter__.return_value = rows
        native = display._rust_plan_channel_folder_display_order
        enabled = os.environ.get("ZULIP_RUST_CHANNEL_FOLDER_DISPLAY") == "1" or (
            supports_default_rust_backend()
            and getattr(
                display._rust_channel_folder_display, "CHANNEL_FOLDER_DISPLAY_ORDER_API", None
            )
            == 1
        )
        self.assertEqual(callable(native), enabled)

        with (
            patch.object(ChannelFolder.objects, "filter", return_value=queryset) as query,
            patch.object(display, "get_channel_folder_data", side_effect=lambda row: dtos[row.id]),
            patch.object(display, "_rust_plan_channel_folder_display_order", wraps=native)
            if enabled
            else patch.object(display, "_rust_plan_channel_folder_display_order", None) as dispatch,
        ):
            active = display.get_channel_folders_in_realm(realm)
            all_rows = display.get_channel_folders_in_realm(realm, include_archived=True)
            if dispatch is not None:
                self.assertEqual(dispatch.call_args_list, [call([-1, 5, -1]), call([-1, 5, -1, 5])])
        self.assertEqual(query.call_args_list, [call(realm=realm), call(realm=realm)])
        queryset.exclude.assert_called_once_with(is_archived=True)
        for actual, row_id in zip(active, [30, 20, 10], strict=True):
            self.assertIs(actual, dtos[row_id])
        for actual, row_id in zip(all_rows, [30, 20, 10, 11], strict=True):
            self.assertIs(actual, dtos[row_id])

    @patch.object(display, "_sort_prepared_channel_folder_rows", None)
    def test_spectator_read_preserves_selected_ids_and_sorts_by_id(self) -> None:
        realm = Realm()
        rows = [_row(30, -1), _row(10, 5), _row(20, -1), _row(11, 5)]
        eligible = MagicMock()
        eligible.values_list.return_value = [30, 20, 10, 11, 30]
        native = display._rust_plan_channel_folder_display_order
        enabled = os.environ.get("ZULIP_RUST_CHANNEL_FOLDER_DISPLAY") == "1" or (
            supports_default_rust_backend()
            and getattr(
                display._rust_channel_folder_display, "CHANNEL_FOLDER_DISPLAY_ORDER_API", None
            )
            == 1
        )
        with (
            patch.object(
                display, "get_web_public_streams_queryset", return_value=eligible
            ) as select,
            patch.object(ChannelFolder.objects, "filter", return_value=rows) as query,
            patch.object(display, "_rust_plan_channel_folder_display_order", wraps=native)
            if enabled
            else patch.object(display, "_rust_plan_channel_folder_display_order", None) as dispatch,
        ):
            folders = display.get_channel_folders_for_spectators(realm)
            if dispatch is not None:
                dispatch.assert_called_once_with([30, 10, 20, 11])
        select.assert_called_once_with(realm)
        eligible.values_list.assert_called_once_with("folder_id", flat=True)
        query.assert_called_once_with(id__in={10, 11, 20, 30})
        self.assertEqual([folder.id for folder in folders], [10, 11, 20, 30])
        self.assertTrue(all(folder.rendered_description == "<p>prepared</p>" for folder in folders))

    @patch.object(display, "_sort_prepared_channel_folder_rows", None)
    def test_malformed_decline_and_large_keys_take_original_sort(self) -> None:
        realm = Realm()
        huge = 2**120
        rows = [_row(30, 1), _row(10, huge), _row(20, 1)]
        for invalid in (
            None,
            (0, 2, 1),
            [],
            [0, 0, 1],
            [2, 0, 1],
            [0, 1, 2],
            [False, 2, 1],
            [-1, 2, 1],
        ):
            with (
                patch.object(ChannelFolder.objects, "filter", return_value=rows),
                patch.object(
                    display, "_rust_plan_channel_folder_display_order", return_value=invalid
                ) as plan,
            ):
                self.assertEqual(
                    [folder.id for folder in display.get_channel_folders_in_realm(realm, True)],
                    [30, 20, 10],
                )
                plan.assert_called_once_with([1, huge, 1])

        with patch.object(ChannelFolder.objects, "filter", return_value=rows):
            self.assertEqual(
                [folder.id for folder in display.get_channel_folders_in_realm(realm, True)],
                [30, 20, 10],
            )


class ChannelFolderDefaultNativeDisplayTest(ZulipTestCase):
    def test_selected_folder_models_match_reference_with_one_query(self) -> None:
        native = display._build_prepared_channel_folder_models
        if native is None:
            self.skipTest("Prepared folder model projection is unavailable")
        realm = self.example_user("hamlet").realm
        ChannelFolder.objects.create(realm=realm, name="پوشهٔ آزمایشی", order=12)
        ChannelFolder.objects.create(realm=realm, name="Archived", is_archived=True)
        for include_archived in (False, True):
            with (
                self.subTest(include_archived=include_archived),
                patch.object(display, "_build_prepared_channel_folder_models", None),
                patch.object(display, "_build_prepared_channel_folder_data", None),
                self.assert_database_query_count(1),
            ):
                reference = display.get_channel_folders_in_realm(realm, include_archived)
            self.assertTrue(reference)
            for decline in (True, False):

                def render(*args: object, should_decline: bool = decline) -> object:
                    result = native(*args)
                    self.assertIsNotNone(result)
                    return None if should_decline else result

                with (
                    self.subTest(decline=decline),
                    patch.object(
                        display, "_build_prepared_channel_folder_models", side_effect=render
                    ) as witness,
                    self.assert_database_query_count(1),
                ):
                    actual = display.get_channel_folders_in_realm(realm, include_archived)
                    self.assertEqual(actual, reference)
                    witness.assert_called_once()

    @patch.object(display, "_assemble_ordered_channel_folder_payloads", None)
    def test_realm_and_spectator_dispatch_after_existing_selection(self) -> None:
        if not supports_default_rust_backend() or os.environ.get(
            "ZULIP_RUST_CHANNEL_FOLDER_DISPLAY"
        ):
            self.skipTest("No-flag startup is tested on Ubuntu 24.04 x86-64")
        backend = display._rust_channel_folder_display
        if getattr(backend, "CHANNEL_FOLDER_DISPLAY_ORDER_API", None) != 1:
            self.skipTest("Wheel predates the default channel-folder ordering contract")

        reader = self.example_user("hamlet")
        realm = reader.realm
        other_realm = self.mit_user("sipbtest").realm
        earlier_id = ChannelFolder.objects.create(realm=realm, name="Second by order", order=5)
        later_id = ChannelFolder.objects.create(realm=realm, name="First by order", order=-2)
        private = ChannelFolder.objects.create(realm=realm, name="Not public", order=8)
        archived = ChannelFolder.objects.create(realm=realm, name="Archived", is_archived=True)
        outside = ChannelFolder.objects.create(realm=other_realm, name="Outside", order=-8)
        for folder in (later_id, earlier_id, outside):
            stream = self.make_stream(f"public {folder.id}", folder.realm, is_web_public=True)
            stream.folder = folder
            stream.save(update_fields=["folder"])
        stream = self.make_stream("ordinary stream", realm)
        stream.folder = private
        stream.save(update_fields=["folder"])

        native = display._sort_prepared_channel_folder_rows
        if native is None:
            self.skipTest("Wheel predates channel-folder row ordering")
        self.login_user(reader)
        with (
            patch.object(display, "_sort_prepared_channel_folder_rows", None),
            patch.object(display, "_rust_plan_channel_folder_display_order", None),
        ):
            api_reference = self.api_get(reader, "/api/v1/channel_folders")
            web_reference = self.client_get("/json/channel_folders")
        with (
            patch.object(display, "_sort_prepared_channel_folder_rows", wraps=native) as plan,
            patch.object(
                display, "_rust_plan_channel_folder_display_order", side_effect=AssertionError
            ),
        ):
            api = self.api_get(reader, "/api/v1/channel_folders")
            web = self.client_get("/json/channel_folders")
            active_native = display.get_channel_folders_in_realm(realm)
            archived_native = display.get_channel_folders_in_realm(realm, include_archived=True)
            spectator = display.get_channel_folders_for_spectators(realm)
        expected_active = [later_id.id, earlier_id.id, private.id]
        for response in (api, web):
            rows = self.assert_json_success(response)["channel_folders"]
            self.assertEqual([row["id"] for row in rows], expected_active)
        self.assertEqual([folder.id for folder in active_native], expected_active)
        self.assertEqual(
            [folder.id for folder in archived_native],
            [later_id.id, archived.id, earlier_id.id, private.id],
        )
        self.assertEqual([folder.id for folder in spectator], [earlier_id.id, later_id.id])
        self.assertEqual(plan.call_count, 5)
        self.assertEqual(api.content, api_reference.content)
        self.assertEqual(web.content, web_reference.content)
        self.assertEqual(plan.call_args_list[-1].args[2], "id")
        self.assertCountEqual(
            [row.id for row in plan.call_args_list[-1].args[0]], [earlier_id.id, later_id.id]
        )

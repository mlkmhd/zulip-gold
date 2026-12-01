from dataclasses import asdict
from unittest.mock import patch

from zerver.lib import channel_folders
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import ChannelFolder


class ChannelFolderResponseRustTest(ZulipTestCase):
    @patch.object(channel_folders, "_assemble_ordered_channel_folder_payloads", None)
    def test_real_member_folder_response_is_byte_identical(self) -> None:
        backend = channel_folders._channel_folder_response_backend
        if backend is None or not hasattr(backend, "assemble_channel_folder_payloads"):
            self.skipTest("No folder response ABI")
        user = self.example_user("hamlet")
        ChannelFolder.objects.create(realm=user.realm, name="فارسی", order=2)
        ChannelFolder.objects.create(realm=user.realm, name="Archived", is_archived=True)
        ChannelFolder.objects.create(realm=self.mit_user("sipbtest").realm, name="Another realm")
        self.login_user(user)
        for url in ("/json/channel_folders", "/json/channel_folders?include_archived=true"):
            with patch.object(channel_folders, "_channel_folder_response_backend", None):
                expected = self.client_get(url)
            with patch.object(
                backend,
                "assemble_channel_folder_payloads",
                wraps=backend.assemble_channel_folder_payloads,
            ) as witness:
                actual = self.client_get(url)
            self.assert_json_success(actual)
            self.assertEqual(actual.content, expected.content)
            witness.assert_called_once()
            self.assertNotContains(actual, "Another realm")

    def test_combined_folder_payload_matches_api_and_web_for_archive_modes(self) -> None:
        user = self.example_user("hamlet")
        realm = user.realm
        second = ChannelFolder.objects.create(realm=realm, name="فارسی", order=2)
        first = ChannelFolder.objects.create(realm=realm, name="Earlier", order=-1)
        tied = ChannelFolder.objects.create(realm=realm, name="Tied", order=2)
        archived = ChannelFolder.objects.create(
            realm=realm, name="Archived", order=1, is_archived=True
        )
        ChannelFolder.objects.create(realm=self.mit_user("sipbtest").realm, name="Another realm")
        self.login_user(user)
        native = channel_folders._assemble_ordered_channel_folder_payloads
        for send in (
            lambda query: self.client_get("/json/channel_folders", query),
            lambda query: self.api_get(user, "/api/v1/channel_folders", query),
        ):
            for include_archived in (False, True):
                with self.subTest(include_archived=include_archived):
                    query = {"include_archived": "true"} if include_archived else {}
                    with patch.object(
                        channel_folders, "_assemble_ordered_channel_folder_payloads", None
                    ):
                        reference = send(query)
                    expected = (
                        [first.id, archived.id, second.id, tied.id]
                        if include_archived
                        else [first.id, second.id, tied.id]
                    )
                    refs = self.assert_json_success(reference)["channel_folders"]
                    self.assertCountEqual([row["id"] for row in refs], expected)
                    self.assertEqual(
                        [row["order"] for row in refs],
                        [-1, 1, 2, 2] if include_archived else [-1, 2, 2],
                    )
                    if native is None:
                        continue
                    with (
                        patch.object(
                            channel_folders,
                            "_assemble_ordered_channel_folder_payloads",
                            wraps=native,
                        ) as witness,
                        patch.object(
                            channel_folders, "_order_realm_folder_rows", side_effect=AssertionError
                        ),
                    ):
                        actual = send(query)
                    self.assertEqual(actual.content, reference.content)
                    witness.assert_called_once()

    def test_payloads_preserve_order_and_decline_non_plain_fields(self) -> None:
        backend = channel_folders._channel_folder_response_backend
        if backend is None or not hasattr(backend, "assemble_channel_folder_payloads"):
            self.skipTest("No folder response ABI")
        rows = [
            channel_folders.ChannelFolderData(
                id=2,
                name="🌿",
                description="فارسی",
                rendered_description="<p>فارسی</p>",
                order=1,
                creator_id=None,
                date_created=99,
                is_archived=False,
            ),
            channel_folders.ChannelFolderData(
                id=1,
                name="Earlier ID",
                description="",
                rendered_description="",
                order=1,
                creator_id=4,
                date_created=3,
                is_archived=True,
            ),
        ]
        expected = [asdict(row) for row in rows]
        actual = channel_folders.format_channel_folder_payloads(rows)
        self.assertEqual(actual, expected)
        self.assertEqual([list(row) for row in actual], [list(row) for row in expected])

        class DifferentName(str):
            __slots__ = ()

        rows[0].name = DifferentName("custom")
        self.assertIsNone(
            backend.assemble_channel_folder_payloads(rows, channel_folders.ChannelFolderData)
        )
        self.assertEqual(
            channel_folders.format_channel_folder_payloads(rows), [asdict(row) for row in rows]
        )

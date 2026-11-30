from unittest import TestCase
from unittest.mock import patch

from zerver.views import channel_folders as app


class ChannelFolderGetEnvelopeRustTest(TestCase):
    def test_preserves_original_list(self) -> None:
        rows = [{"id": 1, "name": "ش"}]
        with patch.object(app, "_channel_folder_get_envelope", None):
            reference = app._get_channel_folder_envelope(rows)
        actual = app._get_channel_folder_envelope(rows)
        self.assertEqual(actual, reference)
        self.assertIs(actual["channel_folders"], rows)

    def test_preserves_original_created_folder_id(self) -> None:
        class FolderId(int):
            pass

        folder_id = FolderId(123)
        native = app._channel_folder_create_envelope
        if native is None:
            data = app._get_channel_folder_create_envelope(folder_id)
        else:
            with patch.object(app, "_channel_folder_create_envelope", wraps=native) as builder:
                data = app._get_channel_folder_create_envelope(folder_id)
            builder.assert_called_once_with(folder_id)
        self.assertEqual(data, {"channel_folder_id": folder_id})
        self.assertIs(data["channel_folder_id"], folder_id)
        with patch.object(app, "_channel_folder_create_envelope", None):
            self.assertEqual(app._get_channel_folder_create_envelope(folder_id), data)

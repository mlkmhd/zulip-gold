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

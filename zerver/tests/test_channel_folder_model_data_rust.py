from datetime import datetime, timezone
from unittest import TestCase
from unittest.mock import patch

from zerver.lib import channel_folders as app
from zerver.models import ChannelFolder


class ChannelFolderModelDataRustTest(TestCase):
    def test_existing_model_values_and_timestamp_match_reference(self) -> None:
        stamp = datetime(1969, 12, 31, 23, 59, 58, 100000, tzinfo=timezone.utc)
        folder = ChannelFolder(
            id=7,
            name="ش",
            description="آزمایشی",
            rendered_description="<p>آزمایشی</p>",
            order=0,
            creator_id=None,
            date_created=stamp,
            is_archived=True,
        )
        with patch.object(app, "_build_prepared_channel_folder_data", None):
            reference = app.get_channel_folder_data(folder)
        result = app.get_channel_folder_data(folder)
        self.assertEqual(result, reference)
        self.assertEqual(result.date_created, -1)

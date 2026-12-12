from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.airbyte import view


class AirbyteDisplayRustTest(TestCase):
    def test_prepared_sync_preserves_output(self) -> None:
        common: dict[str, str | int | bool] = {
            "workspace_name": "فضا",
            "connection_name": "منبع → هدف",
            "connection_url": "https://example.test/connection",
            "source_name": "source",
            "source_url": "https://example.test/source",
            "destination_name": "destination",
            "destination_url": "https://example.test/destination",
            "duration_formatted": "",
            "records_emitted": 10**120,
            "records_committed": -2,
            "bytes_emitted_formatted": "281 kB",
            "bytes_committed_formatted": "0 B",
        }
        cases: tuple[dict[str, str | int | bool], ...] = (
            {"successful_sync": True},
            {"successful_sync": False, "error_message": ""},
            {"successful_sync": False, "error_message": "test\nخط دوم"},
            {"successful_sync": True, "records_emitted": False, "records_committed": True},
            {"successful_sync": True, "workspace_name": "surrogate\ud800"},
        )
        for options in cases:
            with self.subTest(options=options):
                data = common | options
                with patch.object(view, "_render_prepared_airbyte_sync", None):
                    reference = view._render_sync(data)
                actual = view._render_sync(data)
                self.assertEqual(actual, reference)
                self.assertIn(f"{data['records_emitted']} emitted", actual[1])
                self.assertEqual("\n**Error message:** " in actual[1], not data["successful_sync"])

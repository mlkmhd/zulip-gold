from unittest import TestCase
from unittest.mock import Mock

from zerver.lib import scheduled_messages as jobs


class ScheduledListRowsRustTest(TestCase):
    def test_rows_are_read_once_in_order_until_serialization_fails(self) -> None:
        serialize = jobs._serialize_prepared_scheduled_rows
        if serialize is None:
            self.skipTest("requires the current native scheduled rows serializer")
        for method in ("to_dict", "to_reminder_dict"):
            with self.subTest(method=method):
                rows = [Mock(), Mock(), Mock()]
                getattr(rows[0], method).return_value = {"id": 4}
                getattr(rows[1], method).side_effect = ValueError("second row")
                with self.assertRaisesRegex(ValueError, "second row"):
                    serialize(iter(rows), method)
                getattr(rows[0], method).assert_called_once_with()
                getattr(rows[1], method).assert_called_once_with()
                self.assertEqual(rows[2].mock_calls, [])

    def test_result_retains_row_object_identity_and_duplicates(self) -> None:
        serialize = jobs._serialize_prepared_scheduled_rows
        if serialize is None:
            self.skipTest("requires the current native scheduled rows serializer")
        saved = {"text": "ش"}
        row = Mock()
        row.to_dict.return_value = saved
        first, second = serialize((row, row), "to_dict")
        self.assertIs(first, saved)
        self.assertIs(second, saved)
        self.assertEqual(row.to_dict.call_count, 2)

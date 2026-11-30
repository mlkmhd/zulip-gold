from unittest import TestCase
from unittest.mock import MagicMock, Mock, patch

from zerver.models import drafts


class DraftListRowsRustTest(TestCase):
    def test_row_failure_stops_before_later_drafts(self) -> None:
        serialize = drafts._serialize_prepared_draft_list_rows
        if serialize is None:
            self.skipTest("requires current native draft list serializer")
        a, b, c = (Mock(), Mock(), Mock())
        a.to_dict.return_value = {"id": 3}
        b.to_dict.side_effect = ValueError("second")
        with self.assertRaisesRegex(ValueError, "second"):
            serialize(iter((a, b, c)))
        a.to_dict.assert_called_once_with(rust_display_for_get=True)
        b.to_dict.assert_called_once_with(rust_display_for_get=True)
        c.to_dict.assert_not_called()

    def test_display_flag_and_dictionary_identity_match_reference(self) -> None:
        row = Mock()
        body = {"id": 1, "content": "ش 📝"}
        row.to_dict.return_value = body
        rows = MagicMock()
        rows.__iter__.side_effect = lambda: iter([row, row])
        with patch.object(drafts, "_serialize_prepared_draft_list_rows", None):
            reference = drafts.serialize_draft_list_rows(rows)
        result = drafts.serialize_draft_list_rows(rows)
        self.assertEqual(result, reference)
        self.assertIs(result[0], body)
        self.assertIs(result[1], body)
        self.assertEqual(row.to_dict.call_count, 4)
        for invocation in row.to_dict.call_args_list:
            self.assertEqual(invocation.kwargs, {"rust_display_for_get": True})

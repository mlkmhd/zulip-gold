from unittest import TestCase
from unittest.mock import MagicMock, Mock, patch

from zerver.views import custom_profile_fields as app


class CustomProfileFieldEnvelopeRustTest(TestCase):
    def test_order_and_row_identity_are_preserved(self) -> None:
        first, second = Mock(), Mock()
        data1, data2 = {"id": 2}, {"id": 1}
        first.as_dict.return_value = data1
        second.as_dict.return_value = data2

        rows = MagicMock()
        rows.__iter__.side_effect = lambda: iter([first, second])
        result = app._custom_field_list_response(rows)
        first.as_dict.assert_called_once_with()
        second.as_dict.assert_called_once_with()
        self.assertEqual(list(result), ["custom_fields"])
        self.assertIs(result["custom_fields"][0], data1)
        self.assertIs(result["custom_fields"][1], data2)

    def test_create_response_retains_persisted_id(self) -> None:
        class SavedFieldId(int):
            pass

        field_id = SavedFieldId(9)
        actual = app._custom_field_create_response(field_id)
        with patch.object(app, "_build_prepared_profile_field_create_response", None):
            reference = app._custom_field_create_response(field_id)
        self.assertEqual(actual, reference)
        self.assertEqual(actual, {"id": field_id})
        self.assertIs(actual["id"], field_id)

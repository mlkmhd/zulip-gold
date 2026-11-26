from unittest import TestCase
from unittest.mock import MagicMock, Mock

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

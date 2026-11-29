from unittest.mock import patch

from zerver.lib import users
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import CustomProfileField, CustomProfileFieldValue


class ProfileFieldValuesRustTest(ZulipTestCase):
    def test_grouped_values_preserve_omission_overwrite_and_encounter_order(self) -> None:
        first = self.example_user("hamlet")
        second = self.example_user("iago")
        text = CustomProfileField(id=17, field_type=CustomProfileField.SHORT_TEXT)
        date = CustomProfileField(id=5, field_type=CustomProfileField.DATE)
        rows = [
            CustomProfileFieldValue(
                user_profile=second, field=text, value="initial", rendered_value="<p>old</p>"
            ),
            CustomProfileFieldValue(
                user_profile=first, field=date, value="2021-05-01", rendered_value="ignored"
            ),
            CustomProfileFieldValue(
                user_profile=first, field=text, value="سلام", rendered_value=None
            ),
            CustomProfileFieldValue(
                user_profile=second, field=text, value="later", rendered_value=""
            ),
        ]
        with patch.object(users, "_group_prepared_profile_field_values", None):
            reference = users.get_custom_profile_field_values(iter(rows))
        result = users.get_custom_profile_field_values(iter(rows))
        self.assertEqual(result, reference)
        self.assertEqual(list(result), [second.id, first.id])
        self.assertEqual(list(result[first.id]), ["5", "17"])
        self.assertEqual(result[first.id]["5"], {"value": "2021-05-01"})
        self.assertEqual(result[first.id]["17"], {"value": "سلام", "rendered_value": None})
        self.assertEqual(result[second.id]["17"], {"value": "later", "rendered_value": ""})
        self.assertEqual(result[-1], {})
        self.assertEqual(users.get_custom_profile_field_values(iter(())), {})

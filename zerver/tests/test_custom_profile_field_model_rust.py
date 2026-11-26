from unittest import TestCase
from unittest.mock import patch

from zerver.models import custom_profile_fields as app


class CustomProfileFieldModelRustTest(TestCase):
    def test_preserves_optional_key_presence_and_order(self) -> None:
        field = app.CustomProfileField(
            id=9,
            name="ش",
            display_in_profile_summary=False,
            use_for_user_matching=True,
        )
        with patch.object(app, "_render_prepared_custom_profile_field", None):
            reference = field.as_dict()
        actual = field.as_dict()
        self.assertEqual(actual, reference)
        self.assertEqual(list(actual), list(reference))
        self.assertNotIn("display_in_profile_summary", actual)
        self.assertIs(actual["use_for_user_matching"], True)

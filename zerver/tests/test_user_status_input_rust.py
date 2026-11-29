from itertools import product
from unittest.mock import patch

from zerver.lib import user_status
from zerver.lib.test_classes import ZulipTestCase


class UserStatusInputRustTest(ZulipTestCase):
    def test_exact_python_inputs_match_and_unsupported_objects_decline(self) -> None:
        native = user_status._native_prepare_status_update
        if not callable(native):
            self.skipTest("Compatible status preparation extension is unavailable")

        for values in product(
            (None, False, True),
            (None, "", "آماده"),
            (None, "", "car", "\ud800"),
            (None, "", "1f697", "\udfff"),
            (None, "", "unicode_emoji", "\ud800"),
        ):
            with patch.object(user_status, "_native_prepare_status_update", None):
                expected = user_status._prepare_status_update(*values)
            self.assertEqual(native(*values), expected)

        class CustomEmojiName(str):
            __slots__ = ()

        name = CustomEmojiName("")
        self.assertIsNone(native(None, None, name, "1f697", "unicode_emoji"))
        self.assertEqual(
            user_status._prepare_status_update(None, None, name, "1f697", "unicode_emoji"),
            ("", "unicode_emoji", None),
        )

        code = "a status code made at runtime".removesuffix(" at runtime")
        reaction_type = "a kind made at runtime".removesuffix(" at runtime")
        result = native(None, "", "car", code, reaction_type)
        assert result is not None
        self.assertIs(result[0], code)
        self.assertIs(result[1], reaction_type)

    def test_matching_wheel_prefers_native_preparation_in_status_requests(self) -> None:
        native = user_status._native_prepare_status_update
        if not callable(native):
            self.skipTest("Compatible status preparation extension is unavailable")
        user = self.example_user("hamlet")
        path = "/api/v1/users/me/status"
        with patch.object(user_status, "_native_prepare_status_update", wraps=native) as prepare:
            self.assert_json_error(self.api_post(user, path), "Client did not pass any new values.")
            self.assert_json_success(
                self.api_post(user, path, {"status_text": "آماده", "emoji_name": "car"})
            )
            self.assert_json_success(self.api_post(user, path, {"emoji_name": ""}))
        self.assertEqual(prepare.call_count, 3)
        self.assertEqual(user_status.get_user_status(user), {"status_text": "آماده"})

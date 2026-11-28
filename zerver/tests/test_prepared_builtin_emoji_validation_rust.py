from unittest import TestCase
from unittest.mock import Mock, patch

from zerver.lib import emoji
from zerver.lib.exceptions import JsonableError


class PreparedBuiltinEmojiValidationRustTest(TestCase):
    def test_prepared_errors_are_translated_with_the_existing_messages(self) -> None:
        rows = {"5": {"name": "ش", "deactivated": True}}
        cases = (
            ("bad", "bad", "zulip_extra_emoji", "Invalid emoji code."),
            ("bad", "zulip", "zulip_extra_emoji", "Invalid emoji name."),
            ("zulip", "zulip", "unknown", "Invalid emoji type."),
            ("ش", "absent", "realm_emoji", "Invalid custom emoji."),
            ("bad", "5", "realm_emoji", "Invalid custom emoji name."),
            ("ش", "5", "realm_emoji", "This custom emoji has been deactivated."),
        )
        for name, code, kind, message in cases:
            with (
                self.subTest(kind=kind, message=message),
                patch.object(emoji, "get_all_custom_emoji_for_realm", return_value=rows),
                patch.object(emoji, "_", side_effect=lambda value: "local:" + value) as translate,
            ):
                with self.assertRaises(JsonableError) as error:
                    emoji.check_emoji_request(Mock(id=41), name, code, kind)
                self.assertEqual(error.exception.msg, "local:" + message)
                translate.assert_called_once_with(message)

    def test_existing_errors_and_builtin_success_leave_realm_cache_alone(self) -> None:
        realm = Mock()
        with patch.object(emoji, "get_all_custom_emoji_for_realm") as cache:
            emoji.check_emoji_request(realm, "zulip", "zulip", "zulip_extra_emoji")
            with self.assertRaisesRegex(JsonableError, "Invalid emoji code"):
                emoji.check_emoji_request(realm, "bad", "bad", "zulip_extra_emoji")
            with self.assertRaisesRegex(JsonableError, "Invalid emoji name"):
                emoji.check_emoji_request(realm, "bad", "zulip", "zulip_extra_emoji")
            with self.assertRaisesRegex(JsonableError, "Invalid emoji type"):
                emoji.check_emoji_request(realm, "zulip", "zulip", "unknown")
        cache.assert_not_called()

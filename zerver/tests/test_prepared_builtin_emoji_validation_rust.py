from unittest import TestCase
from unittest.mock import Mock, patch

from zerver.lib import emoji
from zerver.lib.exceptions import JsonableError


class PreparedBuiltinEmojiValidationRustTest(TestCase):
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

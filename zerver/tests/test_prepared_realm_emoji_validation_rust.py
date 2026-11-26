from unittest import TestCase
from unittest.mock import Mock, patch

from zerver.lib import emoji
from zerver.lib.exceptions import JsonableError
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import RealmEmoji


class PreparedRealmEmojiValidationRustTest(TestCase):
    def test_name_error_precedes_deactivation_and_uses_selected_cached_entry(self) -> None:
        realm = Mock(id=41)
        rows = {"5": {"name": "ش", "deactivated": True}}
        with patch.object(emoji, "get_all_custom_emoji_for_realm", return_value=rows) as cache:
            with self.assertRaisesRegex(JsonableError, "Invalid custom emoji name"):
                emoji.check_emoji_request(realm, "wrong", "5", "realm_emoji")
            cache.assert_called_once_with(41)
            with self.assertRaisesRegex(JsonableError, "custom emoji has been deactivated"):
                emoji.check_emoji_request(realm, "ش", "5", "realm_emoji")
            with self.assertRaisesRegex(JsonableError, "Invalid custom emoji"):
                emoji.check_emoji_request(realm, "ش", "missing", "realm_emoji")


class PreparedReactionValidationDjangoTest(ZulipTestCase):
    def test_builtin_and_custom_validation_through_real_reaction_view(self) -> None:
        reactor = self.example_user("hamlet")
        author = self.example_user("othello")
        message_id = self.send_personal_message(author, reactor)
        endpoint = f"/api/v1/messages/{message_id}/reactions"
        unicode = {
            "reaction_type": "unicode_emoji",
            "emoji_name": "hamburger",
            "emoji_code": "1f354",
        }
        self.assert_json_error(
            self.api_post(reactor, endpoint, {**unicode, "emoji_code": "invalid"}),
            "Invalid emoji code.",
        )
        self.assert_json_error(
            self.api_post(reactor, endpoint, {**unicode, "emoji_name": "wrong"}),
            "Invalid emoji name.",
        )
        self.assert_json_success(self.api_post(reactor, endpoint, unicode))
        custom = RealmEmoji.objects.get(realm=reactor.realm, name="green_tick")
        payload = {
            "reaction_type": "realm_emoji",
            "emoji_name": custom.name,
            "emoji_code": str(custom.id),
        }
        self.assert_json_error(
            self.api_post(reactor, endpoint, {**payload, "emoji_name": "wrong"}),
            "Invalid custom emoji name.",
        )
        self.assert_json_success(self.api_post(reactor, endpoint, payload))

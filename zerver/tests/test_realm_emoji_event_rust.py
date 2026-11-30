from unittest.mock import patch

import orjson

from zerver.actions import realm_emoji
from zerver.lib.test_classes import ZulipTestCase
from zerver.models.realm_emoji import EmojiInfo


class RealmEmojiEventRustTest(ZulipTestCase):
    def test_prepared_legacy_mapping_and_individual_changes_match(self) -> None:
        native = realm_emoji._build_prepared_realm_emoji_event
        if native is None:
            self.skipTest("Native realm emoji event builder is unavailable")

        def render() -> list[bytes]:
            item = EmojiInfo(
                id="99",
                name="new-emoji",
                source_url="/synthetic/emoji.png",
                still_url=None,
                author_id=5,
                deactivated=False,
            )
            old = EmojiInfo(
                id="2",
                name="old-emoji",
                source_url="/synthetic/old.png",
                still_url="/synthetic/still.png",
                author_id=7,
                deactivated=True,
            )
            by_id = {"99": item, "2": old}
            add = realm_emoji._build_realm_emoji_add_event(item, by_id)
            deactivate = realm_emoji._build_realm_emoji_deactivate_event(2, by_id)
            return [orjson.dumps(event.model_dump()) for event in (add, deactivate)]

        with patch.object(realm_emoji, "_build_prepared_realm_emoji_event", None):
            expected = render()
        with patch.object(realm_emoji, "_build_prepared_realm_emoji_event", wraps=native) as build:
            actual = render()
        self.assertEqual(build.call_count, 2)
        self.assertEqual(actual, expected)
        self.assertEqual(list(orjson.loads(actual[0])["realm_emoji"]), ["99", "2"])
        self.assertEqual(orjson.loads(actual[1])["emoji_id"], "2")
        self.assertTrue(orjson.loads(actual[1])["data"]["deactivated"])

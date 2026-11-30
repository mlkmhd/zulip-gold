from unittest import TestCase
from unittest.mock import patch

from zerver.models import realm_emoji as model
from zerver.models.realm_emoji import EmojiInfo
from zerver.views import realm_emoji as view


class RealmEmojiResponseRustTest(TestCase):
    def test_list_response_keeps_original_index(self) -> None:
        rows: dict[str, EmojiInfo] = {}
        actual = view._realm_emoji_list_response(rows)
        with patch.object(view, "_build_prepared_realm_emoji_list", None):
            self.assertEqual(view._realm_emoji_list_response(rows), actual)
        self.assertEqual(actual, {"emoji": rows})
        self.assertIs(actual["emoji"], rows)

    def test_name_index_ignores_deactivated_and_preserves_last_row(self) -> None:
        first = EmojiInfo(
            id="2",
            name="shared",
            source_url="/emoji/2",
            deactivated=False,
            author_id=4,
            still_url=None,
        )
        second = EmojiInfo(
            id="3",
            name="second",
            source_url="/emoji/3",
            deactivated=False,
            author_id=None,
            still_url="/emoji/still/3",
        )
        replacement = EmojiInfo(
            id="4",
            name="shared",
            source_url="/emoji/4",
            deactivated=False,
            author_id=9,
            still_url=None,
        )
        deactivated = EmojiInfo(
            id="5",
            name="shared",
            source_url="/emoji/5",
            deactivated=True,
            author_id=9,
            still_url=None,
        )
        rows = {"2": first, "3": second, "4": replacement, "5": deactivated}
        with patch.object(model, "get_all_custom_emoji_for_realm", return_value=rows) as cache:
            actual = model.get_name_keyed_dict_for_active_realm_emoji(7)
            cache.assert_called_once_with(7)
            with patch.object(model, "_index_prepared_active_realm_emoji_rows", None):
                reference = model.get_name_keyed_dict_for_active_realm_emoji(7)
        self.assertEqual(actual, reference)
        self.assertEqual(list(actual), ["shared", "second"])
        self.assertIs(actual["shared"], replacement)
        self.assertIs(actual["second"], second)

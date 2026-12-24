from itertools import product
from unittest import TestCase
from unittest.mock import patch

from django.contrib.staticfiles.storage import staticfiles_storage
from django.test import override_settings

from zerver.lib import realm_icon
from zerver.lib.avatar_hash import gravatar_hash
from zerver.models import Realm


class RealmIconSourceRustTest(TestCase):
    def test_existing_sources_and_database_independent_adapters(self) -> None:
        for source, gravatar, default in product(
            ("U", "G", "unknown"), (False, True), (None, "", "https://icons.example.test/⚙.svg")
        ):
            with self.subTest(source=source, gravatar=gravatar, default=default):
                realm = Realm(id=15, string_id="example", icon_source=source, icon_version=7)
                with (
                    override_settings(ENABLE_GRAVATAR=gravatar, DEFAULT_AVATAR_URI=default),
                    patch.object(
                        realm_icon,
                        "get_uploaded_realm_icon_url",
                        return_value="/uploads/icon.png?version=7",
                    ) as uploaded,
                    patch.object(
                        staticfiles_storage, "url", return_value="/static/default.png"
                    ) as static,
                ):
                    if source == "U":
                        expected = "/uploads/icon.png?version=7"
                    elif gravatar:
                        expected = f"https://secure.gravatar.com/avatar/{gravatar_hash('example')}?d=identicon"
                    elif default is not None:
                        expected = default
                    else:
                        expected = "/static/default.png?version=0"
                    self.assertEqual(realm_icon.get_realm_icon_url(realm), expected)
                    if source == "U":
                        uploaded.assert_called_once_with(15, 7)
                    else:
                        uploaded.assert_not_called()
                    if source != "U" and not gravatar and default is None:
                        static.assert_called_once_with("images/default-avatar.png")
                    else:
                        static.assert_not_called()

    def test_native_selection_leaves_irrelevant_settings_unread(self) -> None:
        native = realm_icon._select_realm_icon_source
        if native is None:
            self.skipTest("Rust realm icon selector is not available")

        class GravatarOnly:
            ENABLE_GRAVATAR = True

            @property
            def DEFAULT_AVATAR_URI(self) -> str:
                raise AssertionError("Gravatar must not load the default URL")

        self.assertEqual(native("U", object()), ("uploaded", None))
        self.assertEqual(native("G", GravatarOnly()), ("gravatar", None))

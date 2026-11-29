from unittest import TestCase
from unittest.mock import patch

from zerver.lib import realm_icon


class RealmIconPresentationRustTest(TestCase):
    def test_event_keeps_exact_payload(self) -> None:
        for source, url in (("G", "/default.png"), ("U", "/تصویر.png"), ("", "")):
            with self.subTest(source=source, url=url):
                with patch.object(realm_icon, "_build_prepared_realm_icon_event", None):
                    expected = realm_icon.build_realm_icon_event_data(source, url)
                actual = realm_icon.build_realm_icon_event_data(source, url)
                self.assertEqual(actual, expected)
                self.assertEqual(
                    actual.model_dump(exclude_unset=True), {"icon_source": source, "icon_url": url}
                )

    def test_snapshot_updates_url_before_reading_source(self) -> None:
        native = realm_icon.populate_prepared_realm_icon_snapshot
        if not callable(native):
            self.skipTest("requires the native realm icon snapshot renderer")
        state = {"unrelated": "unchanged"}

        class RealmLike:
            @property
            def icon_source(self) -> str:
                if state["realm_icon_url"] != "/image.png":
                    raise AssertionError("URL must be assigned before reading the icon source")
                return "U"

        realm = RealmLike()

        def get_url(value: RealmLike) -> str:
            self.assertIs(value, realm)
            return "/image.png"

        native(state, realm, get_url)
        self.assertEqual(
            list(state.items()),
            [
                ("unrelated", "unchanged"),
                ("realm_icon_url", "/image.png"),
                ("realm_icon_source", "U"),
            ],
        )

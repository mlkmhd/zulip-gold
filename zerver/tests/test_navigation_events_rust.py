from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.actions import navigation_views as actions
from zerver.lib.event_types import NavigationViewFields, NavigationViewFieldsForUpdate


class NavigationEventsRustTest(SimpleTestCase):
    def test_unchanged_event_models_and_partial_update_fields(self) -> None:
        native = actions._build_prepared_navigation_event
        if native is None:
            self.skipTest("Native navigation event assembler is unavailable")

        fragment = "narrow/is/متن"
        add = NavigationViewFields(fragment=fragment, is_pinned=True, name=None)
        rename = NavigationViewFieldsForUpdate(name="نمای من 🧩")
        unpin = NavigationViewFieldsForUpdate(is_pinned=False)

        def events() -> list[dict[str, object]]:
            return [
                actions._navigation_add_event(add).model_dump(exclude_unset=True),
                actions._navigation_update_event(fragment, rename).model_dump(exclude_unset=True),
                actions._navigation_update_event(fragment, unpin).model_dump(exclude_unset=True),
                actions._navigation_remove_event(fragment).model_dump(exclude_unset=True),
            ]

        with patch.object(actions, "_build_prepared_navigation_event", None):
            expected = events()
        with patch.object(actions, "_build_prepared_navigation_event", wraps=native) as build:
            self.assertEqual(events(), expected)
        self.assertEqual(build.call_count, 4)
        self.assertEqual(expected[1]["data"], {"name": "نمای من 🧩"})
        self.assertEqual(expected[2]["data"], {"is_pinned": False})

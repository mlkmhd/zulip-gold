from unittest import TestCase
from unittest.mock import Mock, patch

from zerver.lib import navigation_views as app
from zerver.models import NavigationView


class NavigationGetRowsRustTest(TestCase):
    def test_malformed_native_result_retains_prepared_identity(self) -> None:
        render = app._render_prepared_navigation_get_rows
        if render is None:
            self.skipTest("requires current native navigation GET row adapter")

        class Named(str):
            __slots__ = ()

        name = Named("ش")
        view = NavigationView(fragment="inbox", is_pinned=True, name=name)
        legacy = Mock()
        renderer = Mock(return_value=[])
        result = render(iter((view, view)), NavigationView, renderer, legacy)
        renderer.assert_called_once_with([("inbox", True, name), ("inbox", True, name)])
        legacy.assert_not_called()
        self.assertIs(result[0]["name"], name)
        self.assertIsNot(result[0], result[1])

    def test_old_extension_uses_the_model_projection(self) -> None:
        user = Mock()
        view = NavigationView(fragment="inbox", is_pinned=True, name=None)
        with (
            patch.object(NavigationView.objects, "filter", return_value=[view]),
            patch.object(app, "_render_prepared_navigation_get_rows", None),
            patch.object(app, "_render_navigation_view_display_rows") as render,
        ):
            self.assertEqual(
                app.get_navigation_views_for_user(user),
                [{"fragment": "inbox", "is_pinned": True, "name": None}],
            )
        render.assert_not_called()

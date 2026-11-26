from unittest import TestCase
from unittest.mock import patch

from zerver.lib.navigation_views import NavigationViewDict
from zerver.views import navigation_views as views


class NavigationGetEnvelopeRustTest(TestCase):
    def test_native_envelope_preserves_exact_prepared_list(self) -> None:
        rows: list[NavigationViewDict] = [{"fragment": "inbox", "is_pinned": True, "name": None}]
        with patch.object(views, "_render_prepared_navigation_get_envelope", None):
            reference = views._navigation_get_envelope(rows)
        actual = views._navigation_get_envelope(rows)
        self.assertEqual(actual, reference)
        self.assertIs(actual["navigation_views"], rows)

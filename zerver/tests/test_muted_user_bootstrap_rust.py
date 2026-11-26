from unittest import TestCase
from unittest.mock import Mock, patch

from zerver.lib import muted_users as app


class MutedUserBootstrapRustTest(TestCase):
    def test_startup_dump_preserves_order_identity_and_duplicate_rows(self) -> None:
        a, b = Mock(), Mock()
        first, second = {"id": 8}, {"id": 4}
        a.model_dump.return_value = first
        b.model_dump.return_value = second
        with patch.object(app, "_render_prepared_muted_user_bootstrap", None):
            expected = app.render_muted_user_bootstrap([a, b, a])
        actual = app.render_muted_user_bootstrap([a, b, a])
        self.assertEqual(actual, expected)
        self.assertIs(actual[0], first)
        self.assertIs(actual[1], second)
        self.assertIs(actual[2], first)

    def test_current_bootstrap_uses_native_list(self) -> None:
        native = app._render_prepared_muted_user_bootstrap
        if native is None:
            self.skipTest("requires current native muted-user startup presentation")
        with patch.object(app, "_render_prepared_muted_user_bootstrap", wraps=native) as render:
            self.assertEqual(app.render_muted_user_bootstrap([]), [])
        render.assert_called_once_with([])

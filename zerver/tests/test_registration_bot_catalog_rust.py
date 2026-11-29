from unittest.mock import patch

from zerver.lib import native_registration_bot_catalog
from zerver.lib.events import fetch_initial_state_data
from zerver.lib.test_classes import ZulipTestCase


class RegistrationBotCatalogRustTest(ZulipTestCase):
    def test_selected_catalogs_match_reference_and_preserve_field_order(self) -> None:
        backend = native_registration_bot_catalog._backend
        if backend is None:
            self.skipTest("Native registration bot catalog is unavailable")
        user = self.example_user("hamlet")
        keys = ("realm_embedded_bots", "realm_incoming_webhook_bots")
        with patch.object(native_registration_bot_catalog, "_backend", None):
            expected = fetch_initial_state_data(user, realm=user.realm, event_types=keys)
        with (
            patch.object(
                backend,
                "build_prepared_embedded_bot_catalog",
                wraps=backend.build_prepared_embedded_bot_catalog,
            ) as embedded,
            patch.object(
                backend,
                "build_prepared_webhook_bot_catalog",
                wraps=backend.build_prepared_webhook_bot_catalog,
            ) as webhook,
        ):
            current = fetch_initial_state_data(user, realm=user.realm, event_types=keys)
        embedded.assert_called_once()
        webhook.assert_called_once()
        for key in keys:
            self.assertEqual(current[key], expected[key])
            self.assertEqual(
                [list(row) for row in current[key]], [list(row) for row in expected[key]]
            )

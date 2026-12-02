from unittest.mock import patch

from zerver.lib.test_classes import ZulipTestCase
from zerver.views import realm_export


class ExportConsentRowsRustTest(ZulipTestCase):
    def test_render_preserves_row_order_and_public_fields(self) -> None:
        native = realm_export._render_prepared_export_consent_rows
        if native is None:
            self.skipTest("Native export consent renderer is unavailable")
        self.assertEqual(native([]), [])
        rows = native([(8, False, 3), (4, True, 1), (8, True, 2)])
        self.assertEqual(
            rows,
            [
                {"user_id": 8, "consented": False, "email_address_visibility": 3},
                {"user_id": 4, "consented": True, "email_address_visibility": 1},
                {"user_id": 8, "consented": True, "email_address_visibility": 2},
            ],
        )
        self.assertEqual(list(rows[0]), ["user_id", "consented", "email_address_visibility"])
        projected = realm_export._render_projected_export_consent_rows
        if callable(projected):
            self.assertEqual(projected(iter(())), [])
            self.assertEqual(projected(iter([(8, False, 3), (4, True, 1), (8, True, 2)])), rows)

    def test_admin_consent_list_is_unchanged(self) -> None:
        native = realm_export._render_prepared_export_consent_rows
        if native is None:
            self.skipTest("Native export consent renderer is unavailable")
        self.login("iago")
        with (
            patch.object(realm_export, "_render_prepared_export_consent_rows", None),
            patch.object(realm_export, "_render_projected_export_consent_rows", None),
        ):
            reference = self.client_get("/json/export/realm/consents")
        self.assert_json_success(reference)
        with (
            patch.object(realm_export, "_render_projected_export_consent_rows", None),
            patch.object(
                realm_export, "_render_prepared_export_consent_rows", wraps=native
            ) as renderer,
        ):
            result = self.client_get("/json/export/realm/consents")
        renderer.assert_called_once()
        self.assert_json_success(result)
        self.assertEqual(result.content, reference.content)

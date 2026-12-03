from itertools import product
from unittest import TestCase

from zerver.lib import realm_asset_path


class RealmAssetPathRustTest(TestCase):
    def test_asset_keys_match_existing_storage_names(self) -> None:
        assets: tuple[realm_asset_path.RealmAsset, ...] = ("icon", "logo", "night_logo")
        for realm_id, asset in product((1, 15, 2**31 - 1), assets):
            expected = f"{realm_id}/realm/{asset}.png"
            self.assertEqual(realm_asset_path.realm_asset_path(realm_id, asset), expected)
            if callable(realm_asset_path._render_realm_asset_path):
                self.assertEqual(
                    realm_asset_path._render_realm_asset_path(realm_id, asset), expected
                )

    def test_unrepresentably_large_id_keeps_reference_format(self) -> None:
        value = 2**75
        self.assertEqual(
            realm_asset_path.realm_asset_path(value, "icon"), f"{value}/realm/icon.png"
        )

from unittest import TestCase
from unittest.mock import patch

import orjson
from django.utils.translation import override

from zerver.lib import external_accounts


class ExternalAccountCatalogRustTest(TestCase):
    def test_catalog_keeps_localized_values_and_order(self) -> None:
        native = external_accounts._render_external_account_catalog
        if not callable(native):
            self.skipTest("requires the current native external account catalog renderer")
        for language in ("en", "de", "fa"):
            with self.subTest(language=language), override(language):
                with patch.object(external_accounts, "_render_external_account_catalog", None):
                    reference = external_accounts.get_default_external_accounts()
                with patch.object(
                    external_accounts, "_render_external_account_catalog", wraps=native
                ) as render:
                    actual = external_accounts.get_default_external_accounts()
                render.assert_called_once()
                self.assertEqual(orjson.dumps(actual), orjson.dumps(reference))
                self.assertEqual(list(actual), list(external_accounts.DEFAULT_EXTERNAL_ACCOUNTS))
                actual["x"]["hint"] = "changed"
                self.assertEqual(external_accounts.get_default_external_accounts(), reference)

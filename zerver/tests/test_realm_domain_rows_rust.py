from unittest.mock import patch

from zerver.lib.test_classes import ZulipTestCase
from zerver.models import RealmDomain, realms


class RealmDomainRowsRustTest(ZulipTestCase):
    def test_selected_domain_rows_preserve_values_order_and_query_count(self) -> None:
        realm = self.example_user("iago").realm
        RealmDomain.objects.bulk_create(
            [
                RealmDomain(realm=realm, domain="z-last.example.test", allow_subdomains=False),
                RealmDomain(realm=realm, domain="a-first.example.test", allow_subdomains=True),
            ]
        )
        with (
            patch.object(realms, "_render_prepared_realm_domain_rows", None),
            self.assert_database_query_count(1),
        ):
            expected = realms.get_realm_domains(realm)
        with self.assert_database_query_count(1):
            actual = realms.get_realm_domains(realm)
        self.assertEqual(actual, expected)
        self.assertEqual(
            list(actual[-1].items()),
            list(expected[-1].items()),
        )
        self.assertIn({"domain": "a-first.example.test", "allow_subdomains": True}, actual)
        self.assertIn({"domain": "z-last.example.test", "allow_subdomains": False}, actual)
        RealmDomain.objects.filter(realm=realm).delete()
        self.assertEqual(realms.get_realm_domains(realm), [])

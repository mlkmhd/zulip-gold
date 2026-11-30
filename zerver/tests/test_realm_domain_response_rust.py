from unittest import TestCase
from unittest.mock import patch

from zerver.models.realms import RealmDomainDict
from zerver.views import realm_domains as app


class RealmDomainResponseRustTest(TestCase):
    def test_list_response_preserves_the_selected_rows(self) -> None:
        rows: list[RealmDomainDict] = [
            {"domain": "zulip.example", "allow_subdomains": True},
            {"domain": "sub.example", "allow_subdomains": False},
        ]
        actual = app._realm_domain_list_response(rows)
        with patch.object(app, "_build_prepared_realm_domain_list", None):
            self.assertEqual(app._realm_domain_list_response(rows), actual)
        self.assertIs(actual["domains"], rows)
        self.assertEqual(app._realm_domain_list_response([]), {"domains": []})

    def test_create_response_preserves_both_stored_values(self) -> None:
        class DomainId(int):
            pass

        class StoredDomain(str):
            __slots__ = ()

        domain_id = DomainId(11)
        domain = StoredDomain("new.example")
        actual = app._realm_domain_create_response(domain_id, domain)
        with patch.object(app, "_build_prepared_realm_domain_result", None):
            self.assertEqual(app._realm_domain_create_response(domain_id, domain), actual)
        self.assertEqual(actual, {"new_domain": [domain_id, domain]})
        self.assertIs(actual["new_domain"][0], domain_id)
        self.assertIs(actual["new_domain"][1], domain)

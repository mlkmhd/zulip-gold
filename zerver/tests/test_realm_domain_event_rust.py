from unittest.mock import patch

import orjson

from zerver.actions import realm_domains
from zerver.lib.event_types import RealmDomainsAddEvent, RealmDomainsChangeEvent
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import RealmDomain


class RealmDomainEventRustTest(ZulipTestCase):
    def test_prepared_domain_events_preserve_exact_typed_output(self) -> None:
        native = realm_domains._build_prepared_realm_domain_event
        if native is None:
            self.skipTest("Native realm domain event builder is unavailable")

        def compare() -> list[bytes]:
            domain = "example.test"
            events = [
                realm_domains._build_realm_domain_upsert_event(
                    RealmDomain(domain=domain, allow_subdomains=allow_subdomains), event_type
                )
                for allow_subdomains in (False, True)
                for event_type in (RealmDomainsAddEvent, RealmDomainsChangeEvent)
            ]
            events.append(realm_domains._build_realm_domain_remove_event(domain))
            return [orjson.dumps(event.model_dump()) for event in events]

        with patch.object(realm_domains, "_build_prepared_realm_domain_event", None):
            expected = compare()
        with patch.object(
            realm_domains, "_build_prepared_realm_domain_event", wraps=native
        ) as build:
            actual = compare()
        self.assertEqual(build.call_count, 5)
        self.assertEqual(actual, expected)
        self.assertEqual(
            orjson.loads(actual[-1]),
            {"type": "realm_domains", "op": "remove", "domain": "example.test"},
        )

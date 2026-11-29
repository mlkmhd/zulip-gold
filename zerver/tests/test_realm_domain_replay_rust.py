from unittest.mock import patch

from zerver.lib import native_realm_domain_replay
from zerver.lib.events import apply_event
from zerver.lib.test_classes import ZulipTestCase


class RealmDomainReplayRustTest(ZulipTestCase):
    def apply_domain(self, state: dict[str, object], event: dict[str, object]) -> None:
        apply_event(
            self.example_user("hamlet"),
            state=state,
            event=event,
            client_gravatar=False,
            slim_presence=False,
            include_subscribers=False,
            linkifier_url_template=False,
            user_list_incomplete=False,
            include_deactivated_groups=False,
        )

    def test_add_update_and_remove_preserve_references_and_order(self) -> None:
        backend = native_realm_domain_replay._backend
        if backend is None:
            self.skipTest("Native organization-domain replay is unavailable")
        match = {"domain": "match.example", "allow_subdomains": False}
        other = {"domain": "other.example", "allow_subdomains": False}
        duplicate = match.copy()
        initial = [match, other]
        state: dict[str, object] = {"realm_domains": initial}
        with patch.object(
            backend, "replay_realm_domain_event", wraps=backend.replay_realm_domain_event
        ) as replay:
            self.apply_domain(
                state, {"type": "realm_domains", "op": "add", "realm_domain": duplicate}
            )
            self.assertIs(state["realm_domains"], initial)
            self.assertIs(initial[2], duplicate)
            self.apply_domain(
                state,
                {
                    "type": "realm_domains",
                    "op": "change",
                    "realm_domain": {"domain": "match.example", "allow_subdomains": True},
                },
            )
            self.assertIs(state["realm_domains"], initial)
            self.assertIs(initial[0], match)
            self.assertIs(initial[2], duplicate)
            self.assertTrue(match["allow_subdomains"])
            self.assertTrue(duplicate["allow_subdomains"])
            self.assertFalse(other["allow_subdomains"])
            self.apply_domain(
                state, {"type": "realm_domains", "op": "remove", "domain": "match.example"}
            )
        self.assertEqual(replay.call_count, 3)
        result = state["realm_domains"]
        assert isinstance(result, list)
        self.assertIsNot(result, initial)
        self.assertEqual(result, [other])
        self.assertIs(result[0], other)

    def test_absent_data_is_only_read_if_used(self) -> None:
        initial: list[object] = []
        state: dict[str, object] = {"realm_domains": initial}
        self.apply_domain(state, {"type": "realm_domains", "op": "change"})
        self.assertIs(state["realm_domains"], initial)
        self.apply_domain(state, {"type": "realm_domains", "op": "remove"})
        self.assertEqual(state["realm_domains"], [])
        self.assertIsNot(state["realm_domains"], initial)

    def test_unsupported_rows_decline_before_any_native_mutation(self) -> None:
        backend = native_realm_domain_replay._backend
        if backend is None:
            self.skipTest("Native organization-domain replay is unavailable")
        match = {"domain": "match.example", "allow_subdomains": False}
        initial = [match, {}]
        event: dict[str, object] = {
            "type": "realm_domains",
            "op": "change",
            "realm_domain": {"domain": "match.example", "allow_subdomains": True},
        }
        self.assertIsNone(backend.replay_realm_domain_event(initial, event))
        self.assertFalse(match["allow_subdomains"])
        with self.assertRaises(KeyError):
            self.apply_domain({"realm_domains": initial}, event)
        self.assertTrue(match["allow_subdomains"])

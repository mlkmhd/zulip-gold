from typing import Any
from unittest.mock import patch

from zerver.lib import events
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Realm


class RealmLogoSnapshotRustTest(ZulipTestCase):
    def test_preserves_callback_order_and_partial_state_when_resolver_raises(self) -> None:
        realm = self.example_user("iago").realm

        def check(*, broken: bool) -> tuple[dict[str, Any], list[tuple[str, bool]]]:
            state: dict[str, Any] = {"unrelated": 12}
            calls: list[tuple[str, bool]] = []

            def url(target: Realm, *, night: bool) -> str:
                self.assertIs(target, realm)
                calls.append(("url", night))
                return "/night.svg" if night else "/روز.svg"

            def source(target: Realm, *, night: bool) -> str:
                self.assertIs(target, realm)
                calls.append(("source", night))
                if night and broken:
                    raise RuntimeError("synthetic storage failure")
                return Realm.LOGO_UPLOADED if night else Realm.LOGO_DEFAULT

            with (
                patch.object(events, "get_realm_logo_url", side_effect=url),
                patch.object(events, "get_realm_logo_source", side_effect=source),
                self.settings(MAX_LOGO_FILE_SIZE_MIB=7),
            ):
                if broken:
                    with self.assertRaisesRegex(RuntimeError, "synthetic storage failure"):
                        events.add_realm_logo_fields(state, realm)
                else:
                    events.add_realm_logo_fields(state, realm)
            return state, calls

        for broken in (False, True):
            with self.subTest(broken=broken):
                with patch.object(events, "populate_prepared_realm_logo_snapshot", None):
                    expected_state, expected_calls = check(broken=broken)
                state, calls = check(broken=broken)
                self.assertEqual(list(state.items()), list(expected_state.items()))
                self.assertEqual(calls, expected_calls)
                self.assertEqual(
                    calls, [("url", False), ("source", False), ("url", True), ("source", True)]
                )
                if broken:
                    self.assertNotIn("realm_night_logo_source", state)
                    self.assertNotIn("max_logo_file_size_mib", state)
                else:
                    self.assertEqual(state["max_logo_file_size_mib"], 7)

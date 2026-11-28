import json
from unittest.mock import patch

from zerver.lib import native_push_text, push_notifications
from zerver.lib.test_classes import ZulipTestCase


class PushRemovePayloadRustTest(ZulipTestCase):
    def test_payloads_match_order_bytes_and_modern_list_identity(self) -> None:
        backend = native_push_text._remove_payload_backend
        if backend is None:
            self.skipTest("No prepared Rust removal payload ABI")
        user_profile = self.example_user("hamlet")
        for ids in ([], [19, 2, 19, -4, 2**63 - 1], [19, 2**80]):
            with (
                self.subTest(ids=ids),
                patch.object(push_notifications, "get_apns_badge_count", return_value=17),
            ):

                def build(
                    ids: list[int],
                ) -> tuple[
                    tuple[dict[str, object], dict[str, object]],
                    dict[str, object],
                    dict[str, object],
                ]:
                    return (
                        push_notifications.get_remove_payload_gcm(user_profile, ids),
                        push_notifications.get_remove_payload_apns(user_profile, ids),
                        push_notifications.get_remove_payload_data_to_encrypt(user_profile, ids),
                    )

                with patch.object(native_push_text, "_remove_payload_backend", None):
                    expected = build(ids)
                with patch.object(
                    backend,
                    "format_mobile_remove_fields",
                    wraps=backend.format_mobile_remove_fields,
                ) as prepare:
                    actual = build(ids)
                self.assertEqual(prepare.call_count, 3)
                self.assertEqual(json.dumps(actual), json.dumps(expected))
                self.assertIs(actual[2]["message_ids"], ids)

    def test_apns_remove_assembly_preserves_order_and_pops_only_legacy_fields(self) -> None:
        backend = native_push_text._apns_message_envelope_backend
        if backend is None or not callable(getattr(backend, "assemble_prepared_apns_remove", None)):
            self.skipTest("No prepared Rust APNs removal envelope")
        user = self.example_user("hamlet")
        ids = [10, 3, 10]
        for badge_count in (0, 9):
            with patch.object(
                push_notifications, "get_apns_badge_count", return_value=badge_count
            ) as badge:
                with patch.object(native_push_text, "_apns_message_envelope_backend", None):
                    expected = push_notifications.get_remove_payload_apns(user, ids)
                badge.reset_mock()
                with patch.object(
                    backend,
                    "assemble_prepared_apns_remove",
                    wraps=backend.assemble_prepared_apns_remove,
                ) as native:
                    actual = push_notifications.get_remove_payload_apns(user, ids)
                badge.assert_called_once_with(user, ids)
            self.assertEqual(json.dumps(actual), json.dumps(expected))
            inner = actual["custom"]["zulip"]
            native.assert_called_once_with(badge_count, inner)
            self.assertIs(native.call_args.args[1], inner)
            self.assertNotIn("server", inner)
            self.assertNotIn("realm_id", inner)

        for payload, missing, remaining in (
            ({"realm_id": 3}, "server", {"realm_id": 3}),
            ({"server": "synthetic.invalid", "keep": 1}, "realm_id", {"keep": 1}),
        ):
            with self.assertRaises(KeyError) as error:
                push_notifications.remove_obsolete_fields_apns(payload)
            self.assertEqual(error.exception.args, (missing,))
            self.assertEqual(payload, remaining)

    def test_unsupported_legacy_input_does_not_mutate_payload_on_decline(self) -> None:
        backend = native_push_text._remove_payload_backend
        if backend is None:
            self.skipTest("No prepared Rust removal payload ABI")
        payload = {"existing": "same"}
        ids = [1, 2**80]
        self.assertFalse(backend.format_mobile_remove_fields(payload, ids, True))
        self.assertEqual(payload, {"existing": "same"})

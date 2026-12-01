from unittest.mock import Mock, patch

from django.test import Client

from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Realm
from zerver.views import auth


class PublicServerSettingsRustTest(ZulipTestCase):
    def test_get_and_head_match_public_server_settings_contract(self) -> None:
        backend = auth._public_server_settings_backend
        prepare = getattr(backend, "append_prepared_server_settings", None)
        route = "/api/v1/server_settings"
        cases = (
            ("", False, "", None),
            ("zulip", False, "", None),
            ("zulip", False, "ZulipInvalid", None),
            ("invalid", False, "", "Invalid subdomain"),
            ("", True, "", "Subdomain required"),
        )
        for subdomain, landing_page, user_agent, error in cases:
            with (
                self.subTest(subdomain=subdomain, landing_page=landing_page, user_agent=user_agent),
                self.settings(ROOT_DOMAIN_LANDING_PAGE=landing_page),
            ):
                # HEAD is supported by Django but not described by OpenAPI.
                head_client = Client()
                host = Realm.host_for_subdomain(subdomain)
                with patch.object(auth, "_public_server_settings_backend", None):
                    reference_get = self.client_get(
                        route, subdomain=subdomain, HTTP_USER_AGENT=user_agent
                    )
                    reference_head = head_client.head(
                        route, HTTP_HOST=host, HTTP_USER_AGENT=user_agent
                    )
                if error is None:
                    payload = self.assert_json_success(reference_get)
                    self.assertEqual(payload["realm_uri"], payload["realm_url"])
                    self.assertEqual(payload["is_incompatible"], user_agent == "ZulipInvalid")
                    for key in ("realm_name", "realm_description", "realm_icon"):
                        self.assertEqual(key in payload, bool(subdomain))
                else:
                    self.assert_json_error_contains(reference_get, error, 400)
                self.assertEqual(reference_head.status_code, reference_get.status_code)
                self.assertEqual(reference_head.content, b"")
                self.assertEqual(
                    reference_head.headers["Content-Type"], reference_get.headers["Content-Type"]
                )

                if prepare is not None:
                    witness = Mock(wraps=prepare)
                    with patch.object(backend, "append_prepared_server_settings", witness):
                        actual_get = self.client_get(
                            route, subdomain=subdomain, HTTP_USER_AGENT=user_agent
                        )
                        actual_head = head_client.head(
                            route, HTTP_HOST=host, HTTP_USER_AGENT=user_agent
                        )
                    for actual, expected in (
                        (actual_get, reference_get),
                        (actual_head, reference_head),
                    ):
                        self.assertEqual(actual.status_code, expected.status_code)
                        self.assertEqual(actual.content, expected.content)
                        self.assertEqual(dict(actual.headers), dict(expected.headers))
                    self.assertEqual(witness.call_count, 2 if error is None else 0)

    def test_native_only_uses_prepared_public_fields_in_order(self) -> None:
        backend = auth._public_server_settings_backend
        if backend is None or not hasattr(backend, "append_prepared_server_settings"):
            self.skipTest("No public server settings response ABI")
        result = {"zulip_version": "synthetic"}
        context = dict.fromkeys(auth._PUBLIC_SERVER_CONTEXT_FIELDS)
        context.update(
            realm_url="https://zulip.example.test",
            email_auth_enabled=False,
            realm_name="",
            external_authentication_methods=[],
            unselected="not a public response field",
        )
        with patch.object(auth, "_public_server_settings_backend", None):
            expected = auth._append_public_server_settings(dict(result), context)
        prepare = backend.append_prepared_server_settings
        actual = prepare(result, context, auth._PUBLIC_SERVER_CONTEXT_FIELDS)
        assert actual is not None
        self.assertEqual(list(actual), list(expected))
        self.assertEqual(actual, expected)
        self.assertIs(
            actual["external_authentication_methods"], context["external_authentication_methods"]
        )
        self.assertNotIn("unselected", actual)
        self.assertEqual(result, {"zulip_version": "synthetic"})
        del context["realm_url"]
        self.assertIsNone(prepare(result, context, auth._PUBLIC_SERVER_CONTEXT_FIELDS))
        with self.assertRaisesRegex(KeyError, "realm_url"):
            auth._append_public_server_settings(result, context)

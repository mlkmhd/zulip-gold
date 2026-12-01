from unittest.mock import patch

import orjson

from zerver.actions import realm_playgrounds as playground_actions
from zerver.actions.realm_playgrounds import check_add_realm_playground
from zerver.actions.realm_settings import do_set_realm_property
from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.types import RealmPlaygroundDict
from zerver.models import RealmAuditLog, RealmPlayground
from zerver.models import realm_playgrounds as playground_model
from zerver.models.realm_audit_logs import AuditLogEventType
from zerver.models.realm_playgrounds import get_realm_playgrounds
from zerver.models.realms import get_realm


class RealmPlaygroundTests(ZulipTestCase):
    def test_removed_playground_snapshot_excludes_id(self) -> None:
        playground = RealmPlayground(
            id=123,
            name="نمونه 🧪",
            pygments_language="Rust",
            url_template="https://code.example.test/{code}",
        )
        actual = playground_actions._removed_playground_data(playground)
        with patch.object(playground_actions, "_render_prepared_removed_playground", None):
            reference = playground_actions._removed_playground_data(playground)
        self.assertEqual(actual, reference)
        self.assertEqual(list(actual), ["name", "pygments_language", "url_template"])
        self.assertEqual(actual["name"], "نمونه 🧪")

    def test_playground_event_projection_preserves_typed_data(self) -> None:
        rows: list[RealmPlaygroundDict] = [
            {
                "id": 8,
                "name": "نمونه 🧪",
                "pygments_language": "Rust",
                "url_template": "https://code.example.test/{code}",
            },
            {
                "id": 2,
                "name": "Python example",
                "pygments_language": "Python",
                "url_template": "https://python.example.test/{code}",
            },
        ]
        actual = playground_actions._make_realm_playgrounds_event(rows)
        with patch.object(playground_actions, "_build_prepared_realm_playgrounds_event", None):
            expected = playground_actions._make_realm_playgrounds_event(rows)
        self.assertEqual(actual.model_dump(), expected.model_dump())
        self.assertEqual([row.id for row in actual.realm_playgrounds], [8, 2])
        self.assertEqual(playground_actions._make_realm_playgrounds_event([]).realm_playgrounds, [])

    def test_native_playground_rows_preserve_selected_storage(self) -> None:
        native = playground_model._render_projected_realm_playground_rows
        if not callable(native):
            self.skipTest("Rust code-playground row renderer is unavailable")
        iago = self.example_user("iago")
        realm = iago.realm
        for name, language in (("نمونه 🧪", "Python"), ("Rust sample", "Rust")):
            result = self.api_post(
                iago,
                "/api/v1/realm/playgrounds",
                {
                    "name": name,
                    "pygments_language": language,
                    "url_template": "https://code.example.test/{code}",
                },
            )
            self.assert_json_success(result)
        with (
            patch.object(playground_model, "_render_prepared_realm_playground_rows", None),
            patch.object(playground_model, "_render_projected_realm_playground_rows", None),
        ):
            expected = get_realm_playgrounds(realm)
        with patch.object(
            playground_model, "_render_projected_realm_playground_rows", wraps=native
        ) as render:
            actual = get_realm_playgrounds(realm)
            render.assert_called_once()
            self.assertEqual(
                tuple(render.call_args.args[0].query.values_select),
                ("id", "name", "pygments_language", "url_template"),
            )
        self.assertEqual(orjson.dumps(actual), orjson.dumps(expected))
        self.assertIn("نمونه 🧪", [row["name"] for row in actual])
        self.assertEqual(
            next(row["url_template"] for row in actual if row["name"] == "Rust sample"),
            "https://code.example.test/{code}",
        )
        self.assertEqual(native(iter(())), [])

    def test_create_one_playground_entry(self) -> None:
        iago = self.example_user("iago")

        payload = {
            "name": "Python playground",
            "pygments_language": "Python",
            "url_template": "https://python.example.com{code}",
        }
        # Now send a POST request to the API endpoint.
        resp = self.api_post(iago, "/api/v1/realm/playgrounds", payload)
        self.assert_json_success(resp)

        # Check if the actual object exists
        realm = get_realm("zulip")
        playground = RealmPlayground.objects.get(realm=realm, name="Python playground")
        self.assertEqual(self.assert_json_success(resp)["id"], playground.id)
        audit = RealmAuditLog.objects.filter(
            realm=realm, event_type=AuditLogEventType.REALM_PLAYGROUND_ADDED
        ).latest("id")
        self.assertEqual(audit.extra_data["added_playground"], {"id": playground.id, **payload})

    def test_create_multiple_playgrounds_for_same_language(self) -> None:
        iago = self.example_user("iago")

        data = [
            {
                "name": "Python playground 1",
                "pygments_language": "Python",
                "url_template": "https://python.example.com{code}",
            },
            {
                "name": "Python playground 2",
                "pygments_language": "Python",
                "url_template": "https://python2.example.com{code}",
            },
        ]
        for payload in data:
            resp = self.api_post(iago, "/api/v1/realm/playgrounds", payload)
            self.assert_json_success(resp)

        realm = get_realm("zulip")
        self.assertTrue(
            RealmPlayground.objects.filter(realm=realm, name="Python playground 1").exists()
        )
        self.assertTrue(
            RealmPlayground.objects.filter(realm=realm, name="Python playground 2").exists()
        )

    def test_invalid_params(self) -> None:
        iago = self.example_user("iago")

        payload = {
            "name": "Invalid characters in pygments language",
            "pygments_language": "a$b$c",
            "url_template": "https://template.com{code}",
        }
        resp = self.api_post(iago, "/api/v1/realm/playgrounds", payload)
        self.assert_json_error(
            resp,
            "Invalid character in language: $",
        )

        payload = {
            "name": "Template with an unexpected variable",
            "pygments_language": "Python",
            "url_template": "https://template.com{?test,code}",
        }
        resp = self.api_post(iago, "/api/v1/realm/playgrounds", payload)
        self.assert_json_error(
            resp, '"code" should be the only variable present in the URL template'
        )

        payload = {
            "name": "Invalid URL template",
            "pygments_language": "Python",
            "url_template": "https://template.com?test={test",
        }
        resp = self.api_post(iago, "/api/v1/realm/playgrounds", payload)
        self.assert_json_error(resp, "Invalid URL template.")

        payload = {
            "name": "Template without the required variable",
            "pygments_language": "Python",
            "url_template": "https://template.com{?test}",
        }
        resp = self.api_post(iago, "/api/v1/realm/playgrounds", payload)
        self.assert_json_error(resp, 'Missing the required variable "code" in the URL template')

    def test_add_realm_playground_validation(self) -> None:
        iago = self.example_user("iago")

        # Test to check that spaces are rejected
        payload = {
            "name": "Bad Name",
            "pygments_language": "rust lang",
            "url_template": "https://example.com",
        }
        result = self.api_post(iago, "/api/v1/realm/playgrounds", payload)
        self.assert_json_error(
            result,
            "Invalid character in language:  ",
        )

        # Test to check that restricted keywords are rejected
        payload = {
            "name": "Bad Keyword",
            "pygments_language": "math",
            "url_template": "https://example.com",
        }
        result = self.api_post(iago, "/api/v1/realm/playgrounds", payload)
        self.assert_json_error(result, "Language 'math' is not allowed.")

    def test_create_already_existing_playground(self) -> None:
        iago = self.example_user("iago")

        payload = {
            "name": "Python playground",
            "pygments_language": "Python",
            "url_template": "https://python.example.com{code}",
        }
        resp = self.api_post(iago, "/api/v1/realm/playgrounds", payload)
        self.assert_json_success(resp)

        resp = self.api_post(iago, "/api/v1/realm/playgrounds", payload)
        self.assert_json_error(
            resp, "Realm playground with this Realm, Pygments language and Name already exists."
        )

    def test_not_realm_admin(self) -> None:
        hamlet = self.example_user("hamlet")

        resp = self.api_post(hamlet, "/api/v1/realm/playgrounds")
        self.assert_json_error(resp, "Must be an organization administrator")

        resp = self.api_delete(hamlet, "/api/v1/realm/playgrounds/1")
        self.assert_json_error(resp, "Must be an organization administrator")

    def test_delete_realm_playground(self) -> None:
        iago = self.example_user("iago")
        realm = get_realm("zulip")

        playground_id = check_add_realm_playground(
            realm,
            acting_user=iago,
            name="Python playground",
            pygments_language="Python",
            url_template="https://python.example.com{code}",
        )
        self.assertTrue(RealmPlayground.objects.filter(name="Python playground").exists())

        result = self.api_delete(iago, f"/api/v1/realm/playgrounds/{playground_id + 1}")
        self.assert_json_error(result, "Invalid playground")

        result = self.api_delete(iago, f"/api/v1/realm/playgrounds/{playground_id}")
        self.assert_json_success(result)
        self.assertFalse(RealmPlayground.objects.filter(name="Python").exists())

    def test_delete_default_code_block_language_playground(self) -> None:
        iago = self.example_user("iago")
        realm = get_realm("zulip")

        playground_id = check_add_realm_playground(
            realm,
            acting_user=iago,
            name="Python playground",
            pygments_language="Python",
            url_template="https://python.example.com{code}",
        )
        self.assertTrue(RealmPlayground.objects.filter(name="Python playground").exists())

        # Set the default code block language to the playground's language
        do_set_realm_property(realm, "default_code_block_language", "Python", acting_user=iago)
        self.assertEqual(realm.default_code_block_language, "Python")
        result = self.api_delete(iago, f"/api/v1/realm/playgrounds/{playground_id}")
        self.assert_json_success(result)
        realm.refresh_from_db()
        self.assertFalse(RealmPlayground.objects.filter(name="Python").exists())
        self.assertEqual(realm.default_code_block_language, "")

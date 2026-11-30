from unittest import TestCase
from unittest.mock import patch

from zerver.actions import realm_linkifiers as actions
from zerver.lib.types import LinkifierDict
from zerver.views import realm_linkifiers as app


class LinkifierResponseRustTest(TestCase):
    def test_list_response_preserves_original_rows(self) -> None:
        rows: list[LinkifierDict] = [
            {
                "id": 9,
                "pattern": "sample",
                "url_template": "https://example.com/sample",
                "example_input": None,
                "reverse_template": None,
                "alternative_url_templates": [],
            }
        ]
        actual = app._linkifier_list_response(rows)
        with patch.object(app, "_build_prepared_linkifier_list", None):
            self.assertEqual(app._linkifier_list_response(rows), actual)
        self.assertEqual(actual, {"linkifiers": rows})
        self.assertIs(actual["linkifiers"], rows)
        self.assertEqual(app._linkifier_list_response([]), {"linkifiers": []})

    def test_create_response_preserves_original_id(self) -> None:
        class LinkifierId(int):
            pass

        linkifier_id = LinkifierId(21)
        actual = app._linkifier_create_response(linkifier_id)
        with patch.object(app, "_build_prepared_linkifier_result", None):
            self.assertEqual(app._linkifier_create_response(linkifier_id), actual)
        self.assertEqual(actual, {"id": linkifier_id})
        self.assertIs(actual["id"], linkifier_id)

    def test_linkifier_event_preserves_order_and_values(self) -> None:
        rows: list[LinkifierDict] = [
            {
                "id": 8,
                "pattern": "نمونه",
                "url_template": "https://example.test/first",
                "example_input": "نمونه",
                "reverse_template": None,
                "alternative_url_templates": ["https://example.test/alternate"],
            },
            {
                "id": 4,
                "pattern": "second",
                "url_template": "https://example.test/second",
                "example_input": None,
                "reverse_template": None,
                "alternative_url_templates": [],
            },
        ]
        for source in ([], rows):
            with self.subTest(source=source):
                actual = actions._make_realm_linkifiers_event(source)
                with patch.object(actions, "_build_prepared_realm_linkifiers_event", None):
                    expected = actions._make_realm_linkifiers_event(source)
                self.assertEqual(actual.model_dump(), expected.model_dump())
                self.assertEqual([row.model_dump() for row in actual.realm_linkifiers], source)

    def test_linkifier_audit_id_and_original_optional_values(self) -> None:
        alternatives = ["https://example.test/alternate"]
        for include_id in (False, True):
            with self.subTest(include_id=include_id):
                args = ("نمونه", "https://example.test", None, "", alternatives)
                actual = actions._linkifier_audit_row(*args, linkifier_id=3, include_id=include_id)
                with patch.object(actions, "_render_prepared_linkifier_audit_row", None):
                    expected = actions._linkifier_audit_row(
                        *args, linkifier_id=3, include_id=include_id
                    )
                self.assertEqual(actual, expected)
                self.assertEqual(list(actual), list(expected))
                self.assertEqual("id" in actual, include_id)
                self.assertIs(actual["alternative_url_templates"], alternatives)

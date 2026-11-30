from unittest import TestCase
from unittest.mock import patch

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

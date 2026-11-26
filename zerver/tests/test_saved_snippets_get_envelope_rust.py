from unittest import TestCase
from unittest.mock import patch

from zerver.views import saved_snippets as views


class SavedSnippetsGetEnvelopeRustTest(TestCase):
    def test_output_keeps_exact_supplied_list(self) -> None:
        rows = [{"id": 3, "title": "ش", "content": "abc", "date_created": 0}]
        with patch.object(views, "_render_prepared_saved_snippet_get_envelope", None):
            reference = views._saved_snippet_get_envelope(rows)
        actual = views._saved_snippet_get_envelope(rows)
        self.assertEqual(actual, reference)
        self.assertIs(actual["saved_snippets"], rows)

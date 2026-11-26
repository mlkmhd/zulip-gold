from datetime import datetime, timezone
from unittest import TestCase
from unittest.mock import Mock

from zerver.actions import saved_snippets as app
from zerver.models import SavedSnippet


class SavedSnippetsGetRowsRustTest(TestCase):
    def test_render_decline_preserves_timestamp_rounding_and_output_order(self) -> None:
        native = app._render_prepared_saved_snippet_get_rows
        if native is None:
            self.skipTest("requires current native saved-snippet GET presentation")
        stamp = datetime(1969, 12, 31, 23, 59, 59, 400000, tzinfo=timezone.utc)
        first = SavedSnippet(id=4, title="ش", content="aa", date_created=stamp)
        second = SavedSnippet(id=2, title="", content="bb", date_created=stamp)
        fallback = Mock(return_value=None)
        result = native(iter([first, second]), SavedSnippet, fallback, int)
        fallback.assert_called_once_with([(4, "ش", "aa", 0), (2, "", "bb", 0)])
        self.assertEqual([row["id"] for row in result], [4, 2])
        self.assertEqual(list(result[0]), ["id", "title", "content", "date_created"])

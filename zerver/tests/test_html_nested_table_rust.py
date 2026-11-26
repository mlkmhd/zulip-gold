from unittest import TestCase
from unittest.mock import patch

from zerver.lib.markdown import from_html as app


class HtmlNestedTableRustTest(TestCase):
    def test_only_outer_layout_table_is_flattened(self) -> None:
        html = (
            "<table><tbody><tr><td>Outer"
            "<table><tr><th>Inner</th></tr><tr><td>ش</td></tr></table>"
            "</td></tr></tbody></table>"
        )
        with patch.object(app, "_flatten_prepared_html_layout_tables", None):
            expected = app.convert_html_to_markdown(html)
        result = app.convert_html_to_markdown(html)
        self.assertEqual(result, expected)
        self.assertIn("Outer", result)
        self.assertIn("| Inner |", result)

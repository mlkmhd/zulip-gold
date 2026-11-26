from unittest import TestCase
from unittest.mock import patch

from defusedxml.ElementTree import fromstring
from markdown import Markdown

from zerver.lib.markdown import nested_code_blocks as app
from zerver.lib.markdown import walk_tree_with_family


class DocsNestedCodeSelectionRustTest(TestCase):
    def test_selects_only_whole_list_paragraph_code(self) -> None:
        root = fromstring(
            "<ul><li><p><code>x</code></p></li>"
            "<li><p>prefix <code>y</code></p></li><li><p><code>z</code> suffix</p></li></ul>"
        )
        processor = app.NestedCodeBlocksRendererTreeProcessor(Markdown(), {})
        tags = walk_tree_with_family(root, processor.get_code_tags)
        with patch.object(app, "_select_prepared_doc_nested_code", None):
            reference = processor.get_nested_code_blocks(tags)
        actual = processor.get_nested_code_blocks(tags)
        self.assertEqual(actual, reference)
        self.assertEqual([tag.result for tag in actual], [("code", "x")])

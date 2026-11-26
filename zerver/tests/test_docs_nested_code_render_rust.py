from unittest import TestCase
from unittest.mock import patch
from xml.etree import ElementTree

from defusedxml.ElementTree import fromstring
from markdown import Markdown

from zerver.lib.markdown import nested_code_blocks as app


class DocsNestedCodeRenderRustTest(TestCase):
    def test_generated_highlight_block_and_sibling_order_match(self) -> None:
        xml = "<ul><li><p>before</p><p><code>ش</code></p><p>after</p></li></ul>"
        expected = fromstring(xml)
        actual = fromstring(xml)
        processor = app.NestedCodeBlocksRendererTreeProcessor(Markdown(), {})
        with (
            patch.object(app, "_render_prepared_doc_nested_code", None),
            patch.object(app, "_replace_prepared_doc_code_node", None),
        ):
            processor.run(expected)
        processor.run(actual)
        self.assertEqual(ElementTree.tostring(actual), ElementTree.tostring(expected))
        self.assertIsNotNone(actual.find("./li/div/pre"))
        self.assertEqual([child.tag for child in next(iter(actual))], ["p", "div", "p"])

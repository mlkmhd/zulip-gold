from unittest import TestCase
from xml.etree.ElementTree import Element, SubElement

from markdown.util import AtomicString

from zerver.lib.markdown import code_blocks as app


class MarkdownCodePlanApplyRustTest(TestCase):
    def test_plan_updates_tree_and_preserves_remaining_blocks(self) -> None:
        apply = app._apply_prepared_markdown_code_plan
        if apply is None:
            self.skipTest("requires current native code plan application")
        root = Element("div")
        blocks = ["old", "second"]
        apply(root, blocks, None, "ش\n", "tail", SubElement, AtomicString)
        rendered = root.find("pre/code")
        self.assertIsNotNone(rendered)
        assert rendered is not None
        self.assertEqual(rendered.text, "ش\n")
        self.assertIs(type(rendered.text), AtomicString)
        self.assertEqual(blocks, ["tail", "second"])

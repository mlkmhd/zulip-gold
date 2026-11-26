from unittest import TestCase
from unittest.mock import Mock
from xml.etree.ElementTree import Element

from markdown.util import AtomicString

from zerver.lib.markdown import code_blocks as app


class MarkdownEmptyPlanApplyRustTest(TestCase):
    def test_empty_plan_updates_list_before_atomic_text_and_skips_if_absent(self) -> None:
        apply = app._apply_prepared_markdown_empty_plan
        if apply is None:
            self.skipTest("requires current native empty-plan application")
        blocks = ["old", "following"]
        code = Element("code")
        code.text = "prior"

        def make_atomic(value: str) -> AtomicString:
            self.assertEqual(blocks, ["remainder", "following"])
            return AtomicString(value)

        atom = Mock(side_effect=make_atomic)
        apply(blocks, code, "fresh", "remainder", atom)
        self.assertEqual(code.text, "fresh")
        atom.assert_called_once_with("fresh")
        atom.reset_mock()
        apply(blocks, None, None, "", atom)
        self.assertEqual(blocks, ["following"])
        atom.assert_not_called()

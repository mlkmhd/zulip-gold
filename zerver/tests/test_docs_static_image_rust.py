from unittest import TestCase
from unittest.mock import Mock, call, patch
from xml.etree import ElementTree

from defusedxml.ElementTree import fromstring
from markdown import Markdown

from zerver.lib.markdown import static as app


class DocsStaticImageRustTest(TestCase):
    def test_only_static_image_paths_are_resolved_in_original_order(self) -> None:
        root = fromstring(
            '<p><img alt="x"/><img src="/static/a.png"/>'
            '<img src="https://example.test/test.png"/><img src="/static/b.png"/></p>'
        )
        expected = fromstring(ElementTree.tostring(root))
        storage = Mock()
        storage.url.side_effect = lambda path: "/assets/" + path
        processor = app.StaticImageProcessor(Markdown())
        with patch.object(app, "staticfiles_storage", storage):
            with patch.object(app, "_rewrite_prepared_static_doc_images", None):
                processor.run(expected)
            storage.reset_mock()
            processor.run(root)
        self.assertEqual(ElementTree.tostring(root), ElementTree.tostring(expected))
        self.assertEqual(storage.url.call_args_list, [call("a.png"), call("b.png")])

from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.lib import native_push_text
from zerver.lib.markdown import markdown_convert
from zerver.lib.push_notifications import get_mobile_push_content
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Message


class MobilePlainPreviewTreeRustTest(SimpleTestCase):
    def test_native_preview_preserves_text_and_tails_in_document_order(self) -> None:
        backend = native_push_text._plain_preview_tree_backend
        if backend is None or not hasattr(backend, "render_plain_mobile_preview_tree"):
            self.skipTest("No mobile plaintext preview tree ABI")
        for html in (
            "simple text",
            "<p>Hello <strong>world</strong> <a href='https://example.test/'>link</a>.</p>",
            "<p>🌿<span>فارسی <em>and nested</em> tail</span> final</p><p>second</p>",
            "<ul><li>one</li><li>two <code>with inset</code> tail</li></ul>",
        ):
            with patch.object(native_push_text, "_plain_preview_tree_backend", None):
                expected = get_mobile_push_content(html)
            with patch.object(
                backend,
                "render_plain_mobile_preview_tree",
                wraps=backend.render_plain_mobile_preview_tree,
            ) as witness:
                actual = get_mobile_push_content(html)
            witness.assert_called_once()
            self.assertEqual(actual, expected)
        self.assertIsNone(
            backend.render_plain_mobile_preview_tree([(0, "root", ""), (2, "bad", "")])
        )

    def test_special_subtree_never_crosses_the_simple_native_boundary(self) -> None:
        backend = native_push_text._plain_preview_tree_backend
        if backend is None or not hasattr(backend, "render_plain_mobile_preview_tree"):
            self.skipTest("No mobile plaintext preview tree ABI")
        for html in (
            '<p>Hello <span class="emoji emoji-1f642"></span></p>',
            (
                '<div class="spoiler-block"><div class="spoiler-header">Title</div>'
                '<div class="spoiler-content">synthetic hidden text</div></div>'
            ),
            "<blockquote><span class='emoji emoji-1f642'></span></blockquote>",
            "<ol><li>one</li></ol>",
            "<p><img class='emoji emoji-1f642' alt='keep legacy emoji'></p>",
        ):
            with patch.object(native_push_text, "_plain_preview_tree_backend", None):
                expected = get_mobile_push_content(html)
            with patch.object(
                backend, "render_plain_mobile_preview_tree", side_effect=AssertionError
            ) as witness:
                self.assertEqual(get_mobile_push_content(html), expected)
            witness.assert_not_called()

    def test_stock_blockquotes_render_with_original_text_lines_and_tails(self) -> None:
        backend = native_push_text._plain_preview_tree_backend
        if backend is None or not hasattr(backend, "render_mobile_preview_quote_tree"):
            self.skipTest("No mobile preview quote tree ABI")
        for html in (
            "<blockquote><p>فارسی and 🌿</p><p>two\n\nthree</p></blockquote>tail",
            "<blockquote>ignored<p>quoted</p><blockquote><p>nested</p></blockquote>inner-tail</blockquote>outer-tail",
            "<blockquote><p>a&#133;b&#8232;c</p></blockquote>",
            "<blockquote>ignored plain block text</blockquote>tail",
        ):
            with patch.object(native_push_text, "_plain_preview_tree_backend", None):
                expected = get_mobile_push_content(html)
            with patch.object(
                backend,
                "render_mobile_preview_quote_tree",
                wraps=backend.render_mobile_preview_quote_tree,
            ) as witness:
                self.assertEqual(get_mobile_push_content(html), expected)
                witness.assert_called_once()
        self.assertIsNone(backend.render_mobile_preview_quote_tree([(0, "", "", 1)]))
        self.assertEqual(
            backend.render_mobile_preview_quote_tree(
                [(0, "", "", False), (1, "ignore", "tail", True), (2, "\ud800", "", False)]
            ),
            "> \ud800\ntail",
        )

    def test_images_and_tables_keep_only_the_original_preview_text(self) -> None:
        backend = native_push_text._plain_preview_tree_backend
        if backend is None or not hasattr(backend, "render_plain_mobile_preview_tree"):
            self.skipTest("No mobile plaintext preview tree ABI")
        cases = (
            (
                "<p>before<img src='https://example.test/secret.png' alt='عکس &amp; ☀'>tail<img src='/hidden.png'>end</p>",
                "beforeعکس & ☀tailend",
            ),
            (
                (
                    "<table><caption>عنوان</caption><thead><tr><th>first</th><th>دوم</th></tr></thead>"
                    "<tbody><tr><td>A <b>bold</b> tail</td><td>B</td></tr></tbody>"
                    "<tfoot><tr><td>last</td></tr></tfoot></table>after"
                ),
                "عنوانfirstدومA bold tailBlastafter",
            ),
            (
                "<table><tr><td><img alt='عکس'> caption</td></tr></table>",
                "عکس caption",
            ),
        )
        for html, expected in cases:
            with patch.object(native_push_text, "_plain_preview_tree_backend", None):
                self.assertEqual(get_mobile_push_content(html), expected)
            with patch.object(
                backend,
                "render_plain_mobile_preview_tree",
                wraps=backend.render_plain_mobile_preview_tree,
            ) as witness:
                self.assertEqual(get_mobile_push_content(html), expected)
            witness.assert_called_once()
            rows = witness.call_args.args[0]
            self.assertNotIn("secret.png", repr(rows))
            self.assertNotIn("hidden.png", repr(rows))

    def test_ordered_tree_preserves_numbers_nested_indentation_and_ignored_tails(self) -> None:
        backend = native_push_text._plain_preview_tree_backend
        if backend is None or not hasattr(backend, "render_mobile_preview_ordered_tree"):
            self.skipTest("No mobile preview ordered tree ABI")
        cases = (
            ("<ol>ignore<li> one </li> tail <li>two</li></ol>ignore", "1. one  tail\n2. two"),
            ("<ol start='-۲'><li> متن </li><li> 🌿 </li></ol>", "-2. متن\n-1. 🌿"),
            (
                "<ol><li>outer<ol start='1_0'><li>x</li><li>y</li></ol>ignored</li></ol>",
                "1. outer\n  10. x\n\n  11. y",
            ),
            ("<ol><li><blockquote><p>quoted</p></blockquote>after</li></ol>", "1. > quoted\nafter"),
            ("<p>before</p><ol>ignored</ol>ignored<p>after</p>", "beforeafter"),
            ("<ol start='9223372036854775807'><li>max</li></ol>", "9223372036854775807. max"),
        )
        for html, expected in cases:
            with (
                patch.object(native_push_text, "_plain_preview_tree_backend", None),
                patch.object(native_push_text, "_ordered_list_backend", None),
            ):
                self.assertEqual(get_mobile_push_content(html), expected, html)
            with patch.object(
                backend,
                "render_mobile_preview_ordered_tree",
                wraps=backend.render_mobile_preview_ordered_tree,
            ) as witness:
                self.assertEqual(get_mobile_push_content(html), expected, html)
                witness.assert_called_once()

        with patch.object(
            backend, "render_mobile_preview_ordered_tree", side_effect=AssertionError
        ) as witness:
            self.assertEqual(
                get_mobile_push_content(
                    "<ol start='9223372036854775807'><li>x</li><li>y</li></ol>"
                ),
                "9223372036854775807. x\n9223372036854775808. y",
            )
            with self.assertRaisesRegex(ValueError, "invalid literal"):
                get_mobile_push_content("<ol start='invalid'><li>x</li></ol>")
            self.assertIn(
                "(…)",
                get_mobile_push_content(
                    "<ol><li><div class='spoiler-block'><div class='spoiler-header'>title</div>"
                    "<div class='spoiler-content'>not visible</div></div></li></ol>"
                ),
            )
            witness.assert_not_called()

    def test_stock_emoji_preview_decodes_unicode_and_preserves_realm_alt(self) -> None:
        backend = native_push_text._plain_preview_tree_backend
        if backend is None or not hasattr(backend, "render_mobile_preview_emoji_tree"):
            self.skipTest("No mobile preview emoji tree ABI")
        html = (
            '<ol><li>before<span class="emoji emoji-1f469-200d-1f4bb" role="img">ignored</span>'
            '<img class="emoji" alt=":گل:" src="/synthetic-realm.png">after</li></ol>'
        )
        with patch.object(native_push_text, "_plain_preview_tree_backend", None):
            self.assertEqual(get_mobile_push_content(html), "1. before👩‍💻:گل:after")
        with patch.object(
            backend,
            "render_mobile_preview_emoji_tree",
            wraps=backend.render_mobile_preview_emoji_tree,
        ) as witness:
            self.assertEqual(get_mobile_push_content(html), "1. before👩‍💻:گل:after")
            witness.assert_called_once()
            self.assertNotIn("synthetic-realm.png", repr(witness.call_args.args))
            self.assertNotIn("ignored", repr(witness.call_args.args))
        with (
            patch.object(backend, "render_mobile_preview_emoji_tree", side_effect=AssertionError),
            patch(
                "zerver.lib.push_notifications.hex_codepoint_to_emoji", return_value="override"
            ) as decode,
        ):
            self.assertEqual(get_mobile_push_content(html), "1. beforeoverride:گل:after")
            decode.assert_called_once_with("1f469-200d-1f4bb")
        with self.assertRaises(ValueError):
            get_mobile_push_content('<span class="emoji emoji-110000" role="img">too high</span>')


class MarkdownRulePreviewRustTest(ZulipTestCase):
    def test_real_markdown_rules_keep_preview_text_and_tails(self) -> None:
        sender = self.example_user("hamlet")
        message = Message(sender=sender, realm=sender.realm)
        backend = native_push_text._plain_preview_tree_backend
        cases = (
            ("پیش **درشت**\n\n***\n\nپس", "render_plain_mobile_preview_tree"),
            ("> پیش\n>\n> ***\n>\n> پس", "render_mobile_preview_quote_tree"),
            (
                "پیش ☕\n\n***\n\nپس",
                "render_mobile_preview_emoji_tree",
            ),
        )
        for content, method in cases:
            with self.subTest(method=method):
                rendered = markdown_convert(
                    content, message_realm=sender.realm, message=message
                ).rendered_content
                self.assertRegex(rendered, r"<hr ?/?>")
                with patch.object(native_push_text, "_plain_preview_tree_backend", None):
                    expected = get_mobile_push_content(rendered)
                self.assertIn("پیش", expected)
                self.assertIn("پس", expected)
                self.assertNotIn("***", expected)
                if not callable(native := getattr(backend, method, None)):
                    self.assertEqual(get_mobile_push_content(rendered), expected)
                else:
                    with patch.object(backend, method, wraps=native) as witness:
                        self.assertEqual(get_mobile_push_content(rendered), expected)
                    witness.assert_called_once()

    def test_void_rule_preserves_adjacent_text_even_without_line_breaks(self) -> None:
        markup = "<p>before</p><hr>after<p>next <em>inline</em> end</p>"
        self.assertEqual(get_mobile_push_content(markup), "beforeafternext inline end")

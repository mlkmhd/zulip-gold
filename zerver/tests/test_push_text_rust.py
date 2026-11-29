import re
from importlib import import_module
from random import Random
from types import ModuleType, SimpleNamespace
from typing import Any
from unittest import SkipTest
from unittest.mock import Mock, patch

import lxml.html
import orjson
from django.test import SimpleTestCase

from zerver.lib import native_push_text
from zerver.lib.push_notifications import (
    get_message_payload,
    get_message_payload_apns,
    get_message_payload_gcm,
    get_mobile_push_content,
    truncate_content,
)
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Message
from zerver.models.scheduled_jobs import NotificationTriggers
from zerver.models.streams import get_stream


def extension() -> ModuleType:
    try:
        native = import_module("_zulip_backend")
    except ModuleNotFoundError as error:
        if error.name != "_zulip_backend":
            raise
        raise SkipTest("Rust extension is not installed") from None
    for name in ("quote_mobile_push_text", "truncate_mobile_push_text"):
        if not callable(getattr(native, name, None)):
            raise SkipTest("Rust extension does not support mobile push text")
    return native


class PushTextRustTest(SimpleTestCase):
    def test_quotes_splitlines_without_discarding_whitespace(self) -> None:
        native = extension()
        boundaries = "\n\r\v\f\x1c\x1d\x1e\x85\u2028\u2029"
        for boundary in [*boundaries, "\r\n"]:
            with self.subTest(boundary=boundary):
                text = boundary.join(("", "سلام", "", "  ", "🙂", ""))
                self.assertEqual(native.quote_mobile_push_text(text), "> سلام\n>   \n> 🙂\n")
        self.assertEqual(native.quote_mobile_push_text(boundaries), "")
        self.assertEqual(native.quote_mobile_push_text("> old\r\n\t"), "> > old\n> \t\n")

    def test_truncation_uses_exact_legacy_codepoint_boundary(self) -> None:
        native = extension()
        rng = Random(49381)
        for length in [0, 1, 198, 199, 200, 201, 202, 600]:
            for _ in range(20):
                text = "".join(rng.choice("aé\u0301🙂\u200d\ufe0fم\r\n") for _ in range(length))
                expected = (text[:200] + "…", True) if length > 200 else (text, False)
                self.assertEqual(native.truncate_mobile_push_text(text), expected)
        text = "🙂" * 200
        result = native.truncate_mobile_push_text(text)
        self.assertIs(result[0], text)
        self.assertEqual(result, (text, False))
        self.assertEqual(native.truncate_mobile_push_text(text + "a"), (text + "…", True))

        if getattr(native, "MOBILE_PUSH_TEXT_API", None) == 1:
            specials = "".join(map(chr, range(0xD800, 0xE000)))
            sample = "\u2028" + "\u0085".join(specials) + "\r\n"
            expected_quote = "".join(f"> {line}\n" for line in sample.splitlines() if line)
            self.assertEqual(native.quote_mobile_push_text(sample), expected_quote)
            self.assertEqual(
                native.truncate_mobile_push_text(specials), (specials[:200] + "…", True)
            )
            short = "\ud800🙂\udfff"
            self.assertIs(native.truncate_mobile_push_text(short)[0], short)

    def test_noncanonical_strings_decline_to_python(self) -> None:
        class StringSubclass(str):
            __slots__ = ()

        native = extension()
        for value in (None, b"plain bytes", StringSubclass("plain subclass")):
            self.assertIsNone(native.quote_mobile_push_text(value))
            self.assertIsNone(native.truncate_mobile_push_text(value))

    def test_noncanonical_plaintext_uses_existing_django_cutoff(self) -> None:
        class StringSubclass(str):
            __slots__ = ()

        exact_limit = StringSubclass("🙂" * 200)
        surrogate = "a" * 199 + "\ud800" + "x"
        backend = extension()
        with patch.object(native_push_text, "_backend", backend):
            self.assertIsNone(native_push_text.truncate(exact_limit))
            expected_quote = (
                f"> {surrogate}\n" if getattr(backend, "MOBILE_PUSH_TEXT_API", None) == 1 else None
            )
            self.assertEqual(native_push_text.quote(surrogate), expected_quote)
            unchanged, truncated = truncate_content(exact_limit)
            self.assertIs(unchanged, exact_limit)
            self.assertFalse(truncated)
            self.assertEqual(truncate_content(surrogate), (surrogate[:200] + "…", True))

    def test_existing_quote_helper_keeps_whitespace_and_rolls_back(self) -> None:
        html = "<blockquote><p>سلام</p>\n<p>🙂</p></blockquote>"
        with patch.object(native_push_text, "_backend", None):
            expected = get_mobile_push_content(html)
        self.assertEqual(expected, "> سلام\n> 🙂\n")
        for candidate in (
            SimpleNamespace(),
            SimpleNamespace(quote_mobile_push_text=Mock(return_value=None)),
        ):
            with patch.object(native_push_text, "_backend", candidate):
                self.assertEqual(get_mobile_push_content(html), expected)


class PushTextPayloadRustTest(ZulipTestCase):
    def test_synthetic_apns_and_gcm_payload_bytes_across_modes(self) -> None:
        backend = extension()
        enabled = native_push_text._backend is backend
        actor = self.example_user("hamlet")
        actor.default_language = "fa"
        stream = get_stream("Verona", actor.realm)
        assert stream.recipient_id is not None
        message = (
            Message.objects.filter(realm_id=actor.realm_id, recipient_id=stream.recipient_id)
            .order_by("id")
            .first()
        )
        assert message is not None
        body = "🙂" * 197 + "e\u0301x"
        message.rendered_content = f"<blockquote><p>{body}</p></blockquote>"
        quote = f"> {body}\n"
        expected_text = quote[:200] + "…"

        def payloads() -> tuple[dict[str, Any], tuple[dict[str, Any], dict[str, Any]]]:
            shared = get_message_payload(actor, message)
            apns = get_message_payload_apns(shared, actor, message, NotificationTriggers.MENTION)
            gcm = get_message_payload_gcm(shared, actor, message)
            return apns, gcm

        with (
            patch.object(native_push_text, "_backend", None),
            patch.object(native_push_text, "_plain_preview_tree_backend", None),
        ):
            expected = payloads()
        self.assertEqual(expected[0]["alert"]["body"], expected_text)
        self.assertEqual(expected[1][0]["content"], expected_text)
        self.assertTrue(expected_text.endswith("e…"))
        expected_bytes = orjson.dumps(expected)
        self.assertEqual(orjson.dumps(payloads()), expected_bytes)

        quote_native = backend.quote_mobile_push_text
        truncate_native = backend.truncate_mobile_push_text
        quotes: list[str | None] = []
        cuts: list[tuple[str, bool] | None] = []

        def witness_quote(text: str) -> str | None:
            self.assertEqual(text, body)
            result: str | None = quote_native(text)
            quotes.append(result)
            return result

        def witness_truncation(text: str) -> tuple[str, bool] | None:
            self.assertEqual(text, quote)
            result: tuple[str, bool] | None = truncate_native(text)
            cuts.append(result)
            return result

        with (
            patch.object(native_push_text, "_plain_preview_tree_backend", None),
            patch.object(backend, "quote_mobile_push_text", side_effect=witness_quote),
            patch.object(backend, "truncate_mobile_push_text", side_effect=witness_truncation),
        ):
            self.assertEqual(orjson.dumps(payloads()), expected_bytes)
        self.assertEqual(quotes, [quote, quote] if enabled else [])
        self.assertEqual(cuts, [(expected_text, True)] * 2 if enabled else [])

        reject_quote = Mock(return_value=None)
        reject_truncate = Mock(return_value=None)
        for candidate in (
            SimpleNamespace(),
            SimpleNamespace(
                quote_mobile_push_text=reject_quote, truncate_mobile_push_text=truncate_native
            ),
            SimpleNamespace(
                quote_mobile_push_text=quote_native, truncate_mobile_push_text=reject_truncate
            ),
        ):
            with (
                patch.object(native_push_text, "_backend", candidate),
                patch.object(native_push_text, "_plain_preview_tree_backend", None),
            ):
                self.assertEqual(orjson.dumps(payloads()), expected_bytes)
        self.assertEqual(reject_quote.call_count, 2)
        self.assertEqual(reject_truncate.call_count, 2)


class MobileOrderedListRustTest(SimpleTestCase):
    def test_native_matches_python_for_preprocessed_rows(self) -> None:
        backend = extension()
        render = getattr(backend, "format_mobile_ordered_list", None)
        if not callable(render):
            self.skipTest("Rust extension does not support mobile ordered lists")

        whitespace = (
            "\u001c\u001d\u001e\u001f\t\n\r\u0085\u00a0\u1680\u2003\u2028\u202f\u205f\u3000"
        )
        cases = [
            [],
            [""],
            ["  ", "foo", f"{whitespace}سلام \u200b\n🙂{whitespace}", "a\u001f b"],
            [" \n  2. nested\n\n  3. nested elsewhere "],
        ]
        for depth in (0, 1, 2, 23):
            for start in (-(2**63), -9, -1, 0, 1, 12345, 2**63 - 5):
                indent = "\n" + "  " * depth if depth else ""
                for rows in cases:
                    with self.subTest(depth=depth, start=start, rows=rows):
                        self.assertEqual(
                            render(rows, start, depth),
                            "\n".join(
                                f"{indent}{number}. {row.strip()}"
                                for number, row in enumerate(rows, start)
                            ),
                        )
        self.assertEqual(render(["last"], 2**63 - 1, 0), f"{2**63 - 1}. last")

        if getattr(backend, "MOBILE_ORDERED_LIST_API", None) == 1:
            special = "".join(map(chr, range(0xD800, 0xE000)))
            self.assertEqual(
                render([" \ud800\t", special + "\u3000"], -1, 0), f"-1. \ud800\n0. {special}"
            )

        class TextSubclass(str):
            __slots__ = ()

        for args in (
            (("tuple",), 1, 0),
            (["foo", "bar"], 2**63 - 1, 0),
            (["foo"], -(2**63) - 1, 0),
            (["foo"], 1, -1),
            (["foo"], 1, 257),
            (["foo"], True, 0),
            (["foo"], 1, False),
            ([TextSubclass("foo")], 1, 0),
        ):
            self.assertIsNone(render(*args))

    def test_real_nested_preview_uses_native_without_receiving_spoiler_body(self) -> None:
        backend = extension()
        render = getattr(backend, "format_mobile_ordered_list", None)
        enabled = native_push_text.get_ordered_list_formatter() is not None
        if not callable(render):
            self.skipTest("Rust extension does not support mobile ordered lists")

        content = (
            '<ol start="-2"><li>first<ol start="7"><li>inner<ol start="-1"><li>deep</li></ol>'
            '</li><li><span class="user-mention">@Fixture</span></li></ol></li>'
            '<li><div class="spoiler-block"><div class="spoiler-header">Title</div>'
            '<div class="spoiler-content">synthetic hidden body</div></div></li></ol>'
        )
        expected = "-2. first\n  7. inner\n    -1. deep\n\n  8. @Fixture\n-1. Title (…)"
        with patch.object(native_push_text, "_ordered_list_backend", None):
            self.assertEqual(get_mobile_push_content(content), expected)

        with patch.object(backend, "format_mobile_ordered_list", wraps=render) as used:
            self.assertEqual(get_mobile_push_content(content), expected)
            self.assertEqual(
                [(call.args[1], call.args[2]) for call in used.call_args_list],
                [(-1, 2), (7, 1), (-2, 0)] if enabled else [],
            )
            self.assertNotIn("synthetic hidden body", str(used.call_args_list))

        self.assertEqual(
            get_mobile_push_content("<ol><li><blockquote><p>quoted</p></blockquote></li></ol>"),
            "1. > quoted",
        )

    def test_decline_and_missing_export_render_each_child_once(self) -> None:
        content = (
            '<ol start="-3"><li><span class="emoji emoji-1f642"></span></li><li>later</li></ol>'
        )
        rejected = Mock(return_value=None)
        for backend in (
            None,
            SimpleNamespace(),
            SimpleNamespace(format_mobile_ordered_list=rejected),
        ):
            with (
                patch.object(native_push_text, "_ordered_list_backend", backend),
                patch(
                    "zerver.lib.push_notifications.hex_codepoint_to_emoji", return_value="🙂"
                ) as emoji,
            ):
                self.assertEqual(get_mobile_push_content(content), "-3. 🙂\n-2. later")
                emoji.assert_called_once_with("1f642")
        rejected.assert_called_once_with(["🙂", "later"], -3, 0)

    def test_unrepresentable_range_and_invalid_start_keep_python_path(self) -> None:
        candidate = Mock(side_effect=AssertionError("unexpected native list"))
        with patch.object(
            native_push_text,
            "_ordered_list_backend",
            SimpleNamespace(format_mobile_ordered_list=candidate),
        ):
            for start in (-(2**63) - 1, 2**63 - 1, 2**100):
                content = f'<ol start="{start}"><li>first</li><li>second</li></ol>'
                self.assertEqual(
                    get_mobile_push_content(content), f"{start}. first\n{start + 1}. second"
                )
            with self.assertRaisesRegex(ValueError, "invalid literal for int"):
                get_mobile_push_content('<ol start="not-a-number"><li>first</li></ol>')
        candidate.assert_not_called()

        start = -(2**100)
        nested = (
            f'<ol start="4"><li>outer<ol start="{start}"><li>inner</li><li>end</li></ol></li></ol>'
        )
        accepted_outer = Mock(return_value=None)
        with patch.object(
            native_push_text,
            "_ordered_list_backend",
            SimpleNamespace(format_mobile_ordered_list=accepted_outer),
        ):
            self.assertEqual(
                get_mobile_push_content(nested),
                f"4. outer\n  {start}. inner\n\n  {start + 1}. end",
            )
        accepted_outer.assert_called_once_with(
            [f"outer\n  {start}. inner\n\n  {start + 1}. end"], 4, 0
        )


class MobilePushElementTextRustTest(SimpleTestCase):
    def test_native_element_text_matches_unicode_and_callback(self) -> None:
        native = native_push_text.get_element_text_renderer()
        if native is None:
            raise SkipTest("Rust extension does not support mobile push element text")
        decoder = Mock(side_effect=lambda code: f"decoded:{code}")
        separators = "\t\n\v\f\r\x1c\x1d\x1e\x1f \x85\xa0\u1680\u2000\u2028\u2029\u202f\u205f\u3000"
        classes = ["", "emoji", "emoji-", "emoji-\u200b", "notemoji-1f642", "emoji-سلام"]
        classes.extend(f"emoji-{space} emoji-1f642{space}emoji-aa" for space in separators)
        for value in classes:
            for tag in ("span", "img", "blockquote"):
                # lxml disallows some CPython whitespace in attributes.
                element = Mock(spec=lxml.html.HtmlElement, tag=tag, text="نوشته")
                attributes = {"class": value, "alt": "تصویر"}
                element.get.side_effect = attributes.get
                decoder.reset_mock()
                match = re.search(r"emoji-(\S+)", value)
                with self.subTest(value=value, tag=tag):
                    if match:
                        self.assertEqual(native(element, decoder), f"decoded:{match[1]}")
                        decoder.assert_called_once_with(match[1])
                    else:
                        expected = {"span": "نوشته", "img": "تصویر", "blockquote": ""}[tag]
                        self.assertEqual(native(element, decoder), expected)
                        decoder.assert_not_called()
        error = ValueError("malformed emoji")
        error_element = lxml.html.Element("span", {"class": "emoji-invalid"})
        with self.assertRaises(ValueError) as context:
            native(error_element, Mock(side_effect=error))
        self.assertIs(context.exception, error)

    def test_complete_html_preview_matches_without_native(self) -> None:
        inputs = (
            '<p>سلام <span class="emoji emoji-1f642">fallback</span> <img alt="تصویر">.</p>',
            '<blockquote><p>نوشته <img alt="🙂"></p></blockquote>',
            '<p>before <span class="emoji-&#160; emoji-1f642">x</span> after</p>',
            '<p>before <span class="emoji-">text</span> after</p>',
        )
        for html in inputs:
            with self.subTest(html=html):
                actual = get_mobile_push_content(html)
                with patch.object(native_push_text, "_element_backend", None):
                    self.assertEqual(actual, get_mobile_push_content(html))


class MobileQuoteAttributionRustTest(SimpleTestCase):
    def test_classification_preserves_anchor_order_and_unicode_colon(self) -> None:
        classify = native_push_text.get_quote_attribution_classifier()
        if classify is None:
            raise SkipTest("Rust extension does not support quote attribution")
        matcher = Mock(side_effect=lambda href: href.startswith("#narrow/"))
        mention = '<span class="user-mention">کاربر</span>'
        said = '<a href="#narrow/channel/12/near/34">گفت</a>'
        other = '<a href="/docs">گفت</a>'
        cases: tuple[tuple[str, bool, list[str]], ...] = (
            (mention + said + "\xa0:\u3000", True, ["#narrow/channel/12/near/34"]),
            (mention + said + "::", False, ["#narrow/channel/12/near/34"]),
            (mention + other + ":", False, ["/docs"]),
            (mention + mention + said + ":", False, []),
            (said + ":", False, []),
            (
                mention + said + said + other + ":",
                False,
                ["#narrow/channel/12/near/34", "#narrow/channel/12/near/34", "/docs"],
            ),
            (
                mention + '<a href="#narrow/channel/12/near/34"></a>:',
                True,
                ["#narrow/channel/12/near/34"],
            ),
        )
        for html, expected, visited in cases:
            with self.subTest(html=html):
                matcher.reset_mock()
                element = lxml.html.fromstring(f"<p>{html}</p>")
                self.assertEqual(classify(element, matcher), expected)
                self.assertEqual([call.args[0] for call in matcher.call_args_list], visited)

        error = ValueError("link callback failed")
        element = lxml.html.fromstring(f"<p>{mention}{said}:</p>")
        with self.assertRaises(ValueError) as context:
            classify(element, Mock(side_effect=error))
        self.assertIs(context.exception, error)

    def test_actual_preview_parity_for_mixed_quote_and_text(self) -> None:
        html = (
            '<p><span class="user-mention">کاربر</span> '
            '<a href="#narrow/channel/12/near/34">said</a>:</p>'
            "<blockquote><p>تصویر 🙂</p></blockquote><p>متن تازه</p>"
        )
        actual = get_mobile_push_content(html)
        with patch.object(native_push_text, "_quote_attribution_backend", None):
            self.assertEqual(actual, get_mobile_push_content(html))

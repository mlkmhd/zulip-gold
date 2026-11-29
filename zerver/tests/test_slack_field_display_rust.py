from collections import defaultdict
from datetime import datetime, timezone
from importlib import import_module
from itertools import product
from random import Random
from typing import SupportsIndex
from unittest import TestCase
from unittest.mock import Mock, patch

from django.core.exceptions import ValidationError
from typing_extensions import override

from zerver.data_import import slack
from zerver.data_import import slack_message_conversion as converter
from zerver.data_import.slack import (
    ThreadMetadata,
    get_thread_key,
    get_thread_reply_notification,
    get_zulip_thread_topic_name,
)
from zerver.lib import timestamp
from zerver.lib.validator import wrap_wild_value


class SlackFieldDisplayRustTest(TestCase):
    def test_native_prepared_table_and_plain_join(self) -> None:
        try:
            native = import_module("_zulip_backend")
            table = native.assemble_prepared_slack_section_table
            join = native.join_prepared_slack_attachment_fields
        except (AttributeError, ImportError):
            self.skipTest("Rust Slack field display is not available")

        first = "tag:متن🌐".removeprefix("tag:")
        self.assertIs(join([first]), first)
        self.assertEqual(join(["", "  a\r", "b\n", ""]), "\n  a\r\nb\n\n")
        self.assertEqual(join([]), "")
        self.assertEqual(table([]), "| | |\n|-|-|\n")
        self.assertEqual(
            table(["آ\r", "second", "  🌐"]),
            "| | |\n|-|-|\n| آ\r | second |\n|   🌐 |  |\n",
        )
        self.assertIsNone(table(["not cleaned\n"]))
        self.assertIsNone(table(["not | cleaned"]))
        if getattr(native, "SLACK_FIELD_DISPLAY_API", None) == 1:
            special = "".join(map(chr, range(0xD800, 0xE000))) + "🙂"
            self.assertEqual(table([special]), f"| | |\n|-|-|\n| {special} |  |\n")
            self.assertEqual(join(["ok", special]), f"ok\n{special}")
        self.assertIsNone(join((first,)))

    def test_section_cleanup_and_single_field_bypass_are_python_owned(self) -> None:
        native = converter._rust_assemble_prepared_slack_section_table
        spy = Mock(wraps=native) if native is not None else None
        block = {
            "type": "section",
            "fields": [
                {"type": "plain_text", "text": "A|\nB"},
                {"type": "mrkdwn", "text": "right\r"},
                {"type": "plain_text", "text": "🌐\u2028end"},
            ],
        }
        singleton = {"type": "section", "fields": [{"type": "plain_text", "text": "A|\nB"}]}
        with (
            patch.object(converter, "_rust_assemble_raw_slack_section_table", None),
            patch.object(converter, "_rust_assemble_prepared_slack_section_table", spy),
        ):
            self.assertEqual(
                converter.render_block(wrap_wild_value("synthetic", block)),
                "| | |\n|-|-|\n| A  B | right\r |\n| 🌐\u2028end |  |",
            )
            self.assertEqual(
                converter.render_block(wrap_wild_value("synthetic", singleton)), "A|\nB"
            )
        if spy is not None:
            spy.assert_called_once_with(["A  B", "right\r", "🌐\u2028end"])

    def test_attachment_only_joins_original_preformatted_rows(self) -> None:
        native = converter._rust_join_prepared_slack_attachment_fields
        spy = Mock(wraps=native) if native is not None else None
        with (
            patch.object(converter, "_rust_render_prepared_slack_attachment_fields", None),
            patch.object(converter, "_rust_join_prepared_slack_attachment_fields", spy),
        ):
            actual = converter.render_attachment(
                wrap_wild_value(
                    "synthetic",
                    {
                        "fields": [
                            {"title": "one", "value": "uno\n\tdos"},
                            {"value": "آ"},
                            {"title": "third", "value": ""},
                        ]
                    },
                )
            )
        self.assertEqual(actual, "*one*: uno\n\tdos\nآ\n*third*")
        if spy is not None:
            spy.assert_called_once_with(["*one*: uno\n\tdos", "آ", "*third*"])

    def test_decline_and_exotic_strings_keep_python_operators(self) -> None:
        class Custom(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        raw = Custom("original")
        with (
            patch.object(
                converter, "_rust_assemble_prepared_slack_section_table", return_value=None
            ) as table,
            patch.object(
                converter, "_rust_join_prepared_slack_attachment_fields", return_value=None
            ) as join,
        ):
            self.assertEqual(
                converter._assemble_section_table([raw]), "| | |\n|-|-|\n| custom |  |\n"
            )
            self.assertEqual(converter._join_attachment_fields([raw, "\ud800"]), "original\n\ud800")
        table.assert_called_once_with([raw])
        join.assert_called_once_with([raw, "\ud800"])

    def test_attachment_renders_validated_pairs_without_changing_text(self) -> None:
        native = converter._rust_render_prepared_slack_attachment_fields
        if native is None:
            self.skipTest("Rust Slack attachment row rendering is unavailable")
        attachment = {
            "fields": [
                {"title": "عنوان", "value": "a\n\t☀"},
                {"value": chr(0xDFFF)},
                {"title": "only", "value": ""},
                {"title": "", "value": ""},
            ]
        }
        wrapped = wrap_wild_value("synthetic", attachment)
        with patch.object(converter, "_rust_render_prepared_slack_attachment_fields", None):
            expected = converter.render_attachment(wrapped)
        with patch.object(
            converter, "_rust_render_prepared_slack_attachment_fields", wraps=native
        ) as render:
            self.assertEqual(converter.render_attachment(wrapped), expected)
            render.assert_called_once_with(
                [("عنوان", "a\n\t☀"), (None, chr(0xDFFF)), ("only", None)]
            )
        self.assertEqual(expected, "*عنوان*: a\n\t☀\n" + chr(0xDFFF) + "\n*only*")
        self.assertEqual(native([]), "")
        self.assertIsNone(native([(None, None)]))

    def test_format_override_runs_before_next_row_validation(self) -> None:
        class RecordingTitle(str):
            __slots__ = ()

            @override
            def __format__(self, spec: str) -> str:
                order.append("first title was formatted")
                return "display"

        order: list[str] = []
        first = {"title": RecordingTitle("first")}
        with self.assertRaises(ValidationError):
            converter.render_attachment(
                wrap_wild_value("synthetic", {"fields": [first, {"title": 23}]})
            )
        self.assertEqual(order, ["first title was formatted"])
        self.assertEqual(
            converter.render_attachment(wrap_wild_value("synthetic", {"fields": [first]})),
            "*display*",
        )
        self.assertEqual(order, ["first title was formatted"] * 2)

    def test_ascii_slack_markup_matches_existing_regex(self) -> None:
        native = converter._rust_convert_ascii_slack_formatting
        if native is None:
            self.skipTest("Rust Slack ASCII markup is unavailable")
        samples = [
            f"{left}{marker}{body}{marker}{right}"
            for marker, left, right, body in product(
                "*~_",
                ("", "a", " ", "\t", "\n", "(", ")", "@", "`", "\\", "*", ".", "$"),
                ("", "z", " ", "\t", "\n", "(", ")", "@", "`", "\\", "*", ".", "$"),
                ("ab", "", " a ", "a\nb", "*c*", "~d~", "_e_"),
            )
        ]
        random = Random(727)
        samples.extend(
            "".join(random.choices("ABC _~*?!()[{}]@.\\`\n\r\t", k=random.randrange(0, 72)))
            for _ in range(6000)
        )
        with patch.object(converter, "_rust_convert_ascii_slack_formatting", None):
            expected = [converter.convert_slack_formatting(text) for text in samples]
        for text, baseline in zip(samples, expected, strict=True):
            self.assertEqual(native(text), baseline, repr(text))
        with patch.object(
            converter, "_rust_convert_ascii_slack_formatting", wraps=native
        ) as render:
            self.assertEqual(converter.convert_slack_formatting("*test*"), "**test**")
            self.assertEqual(converter.convert_slack_formatting("*متن*"), "**متن**")
            self.assertEqual(render.call_count, 2)
        self.assertIsNone(native("*متن*"))
        self.assertIsNone(native(chr(0xD800)))

    def test_utf8_slack_markup_uses_the_installed_regex_categories(self) -> None:
        native = converter._rust_convert_utf8_slack_formatting
        if native is None:
            self.skipTest("Rust Slack UTF-8 markup is unavailable")
        boundary = (
            "",
            "ی",
            "😀",
            "«",
            "»",
            "〈",
            "〉",
            "،",
            "\u2007",
            "\u200c",
            "\u0301",
            "\u2028",
            "\n",
        )
        samples = [
            f"{left}{marker}{body}{marker}{right}"
            for marker, body, left, right in product(
                "*~_", ("آب", "κόσμος", "核\n⚙"), boundary, boundary
            )
        ]
        random = Random(321)
        samples.extend(
            "".join(
                random.choices(
                    "فارسی𐐀«»〈〉　😀\u0301\u200c*~_!? \t\r\n", k=random.randrange(0, 72)
                )
            )
            for _ in range(6500)
        )
        with patch.object(converter, "_rust_convert_ascii_slack_formatting", None):
            expected = [converter.convert_slack_formatting(text) for text in samples]
        left = Mock(wraps=converter._slack_left_unicode_boundary)
        right = Mock(wraps=converter._slack_right_unicode_boundary)
        for text, output in zip(samples, expected, strict=True):
            self.assertEqual(native(text, left, right), output, repr(text))
        left.reset_mock()
        right.reset_mock()
        self.assertEqual(native("😀*فارسی*😀 😀*متن*😀", left, right), "😀**فارسی**😀 😀**متن**😀")
        left.assert_called_once_with("😀")
        right.assert_called_once_with("😀")
        with patch.object(converter, "_rust_convert_utf8_slack_formatting", wraps=native) as render:
            self.assertEqual(converter.convert_slack_formatting("*متن فارسی*"), "**متن فارسی**")
            render.assert_called_once()
        self.assertIsNone(native(chr(0xD800), left, right))

    def test_raw_section_table_normalizes_only_pipes_and_line_feeds(self) -> None:
        native = converter._rust_assemble_raw_slack_section_table
        if native is None:
            self.skipTest("Rust raw Slack table formatter is unavailable")
        special = "".join(map(chr, range(0xD800, 0xE000)))
        data = ["A|\nB\r", "فارسی", f"🌐{special}\x00\u2028|"]
        with patch.object(converter, "_rust_assemble_raw_slack_section_table", None):
            expected = converter._render_slack_section_table(data)
        self.assertEqual(native(data), expected)
        self.assertEqual(converter._render_slack_section_table(data), expected)
        self.assertIn("A  B\r", expected)
        self.assertIn(special + "\x00\u2028", expected)
        self.assertEqual(native([]), "| | |\n|-|-|\n")
        self.assertIsNone(native(tuple(data)))

    def test_raw_section_table_keeps_custom_replace_and_single_field_unchanged(self) -> None:
        seen: list[tuple[str, str]] = []

        class CustomCell(str):
            __slots__ = ()

            @override
            def replace(self, old: str, new: str, count: SupportsIndex = -1, /) -> str:
                seen.append((old, new))
                return super().replace(old, new, count)

        raw = CustomCell("first|\nsecond")
        self.assertEqual(
            converter._render_slack_section_table([raw, "other"]),
            "| | |\n|-|-|\n| first  second | other |\n",
        )
        self.assertEqual(seen, [("\n", " ")])
        singleton = {"type": "section", "fields": [{"type": "plain_text", "text": raw}]}
        self.assertEqual(converter.render_block(wrap_wild_value("synthetic", singleton)), raw)
        self.assertEqual(seen, [("\n", " ")])

    def test_prepared_labels_preserve_block_headings_links_and_input_checks(self) -> None:
        native = converter._rust_format_prepared_slack_block_label
        if native is None:
            self.skipTest("Rust Slack block label formatter is unavailable")
        url = "https://example.org/p?x=1&y=2"
        inputs = (
            (
                converter.render_block,
                {"type": "header", "text": {"type": "plain_text", "text": "عنوان"}},
                "## عنوان",
            ),
            (
                converter.render_block,
                {"type": "image", "alt_text": "[عکس]", "image_url": url},
                f"[[عکس]]({url})",
            ),
            (
                converter.render_block_element,
                {"type": "image", "alt_text": "ignored", "image_url": "not a URL"},
                "",
            ),
            (converter.render_attachment, {"title": "[س]", "title_link": url}, f"## [[س]]({url})"),
            (converter.render_attachment, {"title": "س", "title_link": "not a URL"}, "## س"),
        )
        for render, data, expected in inputs:
            value = wrap_wild_value("synthetic", data)
            with patch.object(converter, "_rust_format_prepared_slack_block_label", None):
                self.assertEqual(render(value), expected)
            self.assertEqual(render(value), expected)
        self.assertEqual(native("\ud800[\u2028]", "\udfff", True), "## [\ud800[\u2028]](\udfff)")

    def test_rare_label_subclasses_preserve_addition_and_formatting(self) -> None:
        class Label(str):
            __slots__ = ()

            def __radd__(self, other: str) -> str:
                return other + "custom addition"

            @override
            def __format__(self, spec: str) -> str:
                return "custom formatting"

        label = Label("label")
        self.assertEqual(converter._render_slack_heading(label), "## custom addition")
        self.assertEqual(
            converter._render_slack_heading(label, legacy=True), "## custom formatting"
        )
        self.assertEqual(converter._render_slack_link(label, "/test"), "[custom formatting](/test)")


class SlackAttachmentTimeRustTest(TestCase):
    def test_attachment_keeps_footer_timestamp_order_and_decimal_conversion(self) -> None:
        for raw, expected in (
            (-1, "1969-12-31T23:59:59"),
            ("-1.9", "1969-12-31T23:59:59"),
            ("۰.۹", "1970-01-01T00:00:00"),
            ("1_000e0", "1970-01-01T00:16:40"),
            (951782400, "2000-02-29T00:00:00"),
        ):
            with self.subTest(raw=raw):
                self.assertEqual(
                    converter.render_attachment(
                        wrap_wild_value("synthetic", {"text": "body", "footer": "پایان", "ts": raw})
                    ),
                    f"body\n\nپایان\n\n<time:{expected}+00:00>",
                )
        for raw, error in (
            ("", None),
            (0, None),
            (True, None),
            ("nan", ValueError),
            ("inf", OverflowError),
            ("invalid", ValidationError),
            (10**100, OverflowError),
        ):
            with self.subTest(raw=raw):
                data = wrap_wild_value("synthetic", {"ts": raw})
                if error is not None:
                    with self.assertRaises(error):
                        converter.render_attachment(data)
                elif raw is True:
                    self.assertEqual(
                        converter.render_attachment(data), "<time:1970-01-01T00:00:01+00:00>"
                    )
                else:
                    self.assertEqual(converter.render_attachment(data), "")

    def test_native_timestamp_matches_cpython_throughout_calendar(self) -> None:
        native = timestamp._rust_format_unix_global_time
        if native is None:
            self.skipTest("No Rust Unix timestamp display")
        earliest = -62_135_596_800
        latest = 253_402_300_799
        random = Random(921834)
        dates = [
            earliest,
            earliest + 1,
            -86_401,
            -86_400,
            -86_399,
            -1,
            0,
            1,
            86_399,
            86_400,
            latest - 1,
            latest,
            *(random.randint(earliest, latest) for _ in range(4096)),
        ]
        for seconds in dates:
            text = datetime.fromtimestamp(seconds, timezone.utc).isoformat(timespec="seconds")
            self.assertEqual(native(seconds), f"<time:{text}>", seconds)
        for invalid in (earliest - 1, latest + 1, 10**100, True, "42", 0.0):
            self.assertIsNone(native(invalid))

        with patch.object(timestamp, "_rust_format_unix_global_time", wraps=native) as witness:
            self.assertEqual(
                converter.render_attachment(wrap_wild_value("synthetic", {"ts": "-1.9"})),
                "<time:1969-12-31T23:59:59+00:00>",
            )
            witness.assert_called_once_with(-1)


class SlackMissingThreadParentRustTest(TestCase):
    def test_partial_import_preserves_topic_timestamp_and_existing_mapping(self) -> None:
        for raw in ("-0.1", "0.9999999", "951782400.3", "-62135596800"):
            with self.subTest(raw=raw):
                value = datetime.fromtimestamp(float(raw), timezone.utc)
                message = {"thread_ts": raw, "ts": "987656123.3", "parent_user_id": "parent"}
                self.assertEqual(
                    slack.create_topic_name_for_message(
                        {}, "general", "", True, False, message, {}, {}
                    ),
                    value.strftime("%Y/%m/%d %H:%M:%S") + " No channel message",
                )
                linked = {f"{raw}-parent": ThreadMetadata("link", "existing topic")}
                self.assertEqual(
                    slack.create_topic_name_for_message(
                        {}, "general", "", True, False, message, {}, linked
                    ),
                    "existing topic",
                )

    def test_only_missing_parent_selects_native_display(self) -> None:
        native = slack._format_prepared_missing_parent_topic
        if native is None:
            self.skipTest("No Rust orphan reply display")
        data = {"thread_ts": "0.9999999", "ts": "1.5", "parent_user_id": "parent"}
        with patch.object(slack, "_format_prepared_missing_parent_topic", wraps=native) as witness:
            self.assertEqual(
                slack.create_topic_name_for_message({}, "general", "", True, False, data, {}, {}),
                "1970/01/01 00:00:01 No channel message",
            )
            linked = {"0.9999999-parent": ThreadMetadata("link", "existing topic")}
            self.assertEqual(
                slack.create_topic_name_for_message(
                    {}, "general", "", True, False, data, {}, linked
                ),
                "existing topic",
            )
        witness.assert_called_once_with((1970, 1, 1, 0, 0, 1))
        self.assertIsNone(native((999, 1, 1, 0, 0, 0)))
        self.assertIsNone(native((2100, 2, 29, 0, 0, 0)))


class SlackThreadDisplayRustTest(TestCase):
    def test_prepared_topic_and_reply_preserve_original_values(self) -> None:
        backend = converter._rust_slack_field_display
        if backend is None or not hasattr(backend, "prepare_slack_thread_topic"):
            self.skipTest("No Rust Slack thread display ABI")
        day = "2025-03-20"
        for space, left, right in product(
            ("\r\n\t", "\x1c\x1f", "\xa0", "\u3000", "\u200b", "\u0085"),
            ("", " فارسی🌱 ", "a"),
            ("", "é e\u0301"),
        ):
            message = space + left + space + right + space
            expected = f"{day} {' '.join(message.split())}".strip()
            self.assertEqual(converter.prepare_slack_thread_topic(day, message), expected)
        self.assertIsNone(converter.prepare_slack_thread_topic(day, "\ud800"))
        self.assertEqual(converter.prepare_slack_thread_topic("  date \t", " a "), "date \t a")
        self.assertEqual(converter.prepare_slack_thread_topic("  date \t", "   "), "date")
        self.assertEqual(
            converter.format_slack_thread_reply(1, "#**room>موضوع**"),
            "\n\n*1 reply in #**room>موضوع***",
        )
        self.assertEqual(
            converter.format_slack_thread_reply(2, "#**room>🌱\ud800**"),
            "\n\n*2 replies in #**room>🌱\ud800***",
        )
        self.assertIsNone(backend.format_prepared_slack_thread_reply(0, "topic"))
        self.assertIsNone(backend.format_prepared_slack_thread_reply(True, "topic"))

    def test_import_uses_native_topic_and_reply_with_legacy_parity(self) -> None:
        backend = converter._rust_slack_field_display
        if backend is None or not hasattr(backend, "prepare_slack_thread_topic"):
            self.skipTest("No Rust Slack thread display ABI")
        date = datetime(2025, 3, 20, tzinfo=timezone.utc)
        messages = ["\tفارسی " + "🌱" * 80, "فارسی\n" + "🌱" * 80, "\ud800", "   "]
        parent = {"ts": "1.000", "thread_ts": "1.000", "user": "U1"}
        key = get_thread_key(parent)
        metadata = {key: ThreadMetadata("#**room>موضوع**", "موضوع")}

        def snapshot() -> tuple[list[str], dict[str, int], list[str]]:
            counter: dict[str, int] = defaultdict(int)
            names = [get_zulip_thread_topic_name(message, date, counter) for message in messages]
            notes = [
                get_thread_reply_notification(True, parent, metadata, {key: count})
                for count in (0, 1, 2, 2**70)
            ]
            return names, dict(counter), notes

        with patch.object(converter, "_rust_slack_field_display", None):
            expected = snapshot()
        with (
            patch.object(
                backend, "prepare_slack_thread_topic", wraps=backend.prepare_slack_thread_topic
            ) as topics,
            patch.object(
                backend,
                "format_prepared_slack_thread_reply",
                wraps=backend.format_prepared_slack_thread_reply,
            ) as replies,
        ):
            self.assertEqual(snapshot(), expected)
            self.assertEqual(topics.call_count, len(messages))
            self.assertEqual(replies.call_count, 3)
        self.assertTrue(expected[0][1].endswith("… (2)"))
        self.assertEqual(expected[2][1], "\n\n*1 reply in #**room>موضوع***")

    def test_exact_topic_collision_suffix_preserves_codepoints_and_slice_stops(self) -> None:
        backend = converter._rust_slack_field_display
        if backend is None or not hasattr(backend, "format_prepared_slack_thread_topic"):
            self.skipTest("No Rust Slack final-topic ABI")
        for value, limit, collision in product(
            ("", "a🌱", "فارسی" * 20, "\ud800a\udfff🌱"),
            (-7, -1, 0, 1, 2, 4, 9, 60),
            (-3, 0, 1, 8, 99, 999999),
        ):
            count = f" ({collision + 1})" if collision > 0 else ""
            width = limit - len(count)
            expected = (value[: width - 1] + "…" if len(value) > width else value) + count
            self.assertEqual(converter.finish_slack_thread_topic(value, limit, collision), expected)
        self.assertIsNone(converter.finish_slack_thread_topic("topic", 60, 2**63 - 1))
        self.assertIsNone(converter.finish_slack_thread_topic("topic", 60, 2**100))


class SlackBlockFallbackRustTest(TestCase):
    def test_exact_prepared_parts_keep_original_raw_text_choice(self) -> None:
        backend = converter._rust_slack_field_display
        if backend is None or not hasattr(backend, "prepared_slack_blocks_need_raw"):
            self.skipTest("No Rust Slack prepared-block fallback ABI")
        native = backend.prepared_slack_blocks_need_raw
        candidates = ("", " ", "\u3000", "\n", "\ud800", "فارسی🌱")
        for length in range(4):
            for parts in product(candidates, repeat=length):
                self.assertEqual(native(list(parts)), set(parts) in ({""}, set()))
        self.assertIsNone(native(("not a list",)))

        class CustomText(str):
            __slots__ = ()

        self.assertIsNone(native(["nonempty", CustomText("")]))

    def test_import_retains_supported_blocks_partial_rich_text_and_attachments(self) -> None:
        backend = converter._rust_slack_field_display
        if backend is None or not hasattr(backend, "prepared_slack_blocks_need_raw"):
            self.skipTest("No Rust Slack prepared-block fallback ABI")
        native = backend.prepared_slack_blocks_need_raw
        snapshots: list[list[str]] = []

        def check_parts(parts: list[str]) -> bool | None:
            snapshots.append(parts.copy())
            result: bool | None = native(parts)
            return result

        for blocks, expected in (
            ([], "متن اصلی\nپیوست"),
            ([{"type": "actions"}], "متن اصلی\nپیوست"),
            ([{"type": "divider"}], "----\nپیوست"),
            ([{"type": "divider"}, {"type": "rich_text"}], "----\nمتن اصلی\nپیوست"),
            (
                [{"type": "section", "text": {"type": "plain_text", "text": "بدنه"}}],
                "بدنه\nپیوست",
            ),
        ):
            message = wrap_wild_value(
                "message",
                {"text": "متن اصلی", "blocks": blocks, "attachments": [{"text": "پیوست"}]},
            )
            with patch.object(converter, "_rust_slack_field_display", None):
                self.assertEqual(converter.process_slack_block_and_attachment(message), expected)
            snapshots.clear()
            with patch.object(
                backend, "prepared_slack_blocks_need_raw", side_effect=check_parts
            ) as check:
                self.assertEqual(converter.process_slack_block_and_attachment(message), expected)
                check.assert_called_once()
                self.assertNotIn("پیوست", snapshots[0])

    def test_noncanonical_piece_keeps_python_hash_order_before_attachment(self) -> None:
        events: list[str] = []

        class CustomText(str):
            __slots__ = ()

            @override
            def __hash__(self) -> int:
                events.append("hash")
                return super().__hash__()

        message = wrap_wild_value(
            "message",
            {"text": "raw", "blocks": [{"type": "divider"}], "attachments": [{"text": "tail"}]},
        )

        def render_attachment(attachment: object) -> str:
            events.append("attachment")
            return "tail"

        with (
            patch.object(converter, "render_block", return_value=CustomText("body")),
            patch.object(converter, "render_attachment", side_effect=render_attachment),
        ):
            self.assertEqual(converter.process_slack_block_and_attachment(message), "body\ntail")
        self.assertEqual(events, ["hash", "attachment"])


class SlackLinkDisplayRustTest(TestCase):
    def test_stock_link_and_email_rendering_matches_original_sequence(self) -> None:
        backend = converter._rust_slack_field_display
        if backend is None or not hasattr(backend, "render_prepared_slack_link_text"):
            self.skipTest("No Rust Slack prepared-link ABI")
        native = backend.render_prepared_slack_link_text
        pieces = (
            "",
            "متن 🌱",
            "<https://docs.example.test/files|راهنما>",
            "<http://example.test>",
            "<https://example.test/path|label|secondary>",
            "<mailto:person@example.test|other@example.test>",
            "<someone@example.test>",
        )
        for converter_function in (converter.convert_link_format, converter.convert_mailto_format):
            for a, b in product(pieces, repeat=2):
                text = f"{a} {b} {a}"
                with patch.object(converter, "_rust_slack_field_display", None):
                    reference = converter_function(text)
                with patch.object(backend, "render_prepared_slack_link_text", wraps=native) as run:
                    self.assertEqual(converter_function(text), reference)
                    run.assert_called_once()
        self.assertEqual(
            converter.convert_link_format("<https://example.test|عنوان>"),
            ("[عنوان](https://example.test)", True),
        )
        self.assertEqual(
            converter.convert_mailto_format("<mailto:person@example.test|person@example.test>"),
            ("mailto:person@example.test", True),
        )
        self.assertIsNone(native("text", [("not bracketed", None)]))
        self.assertIsNone(
            native("\ud800 <https://example.test>", [("<https://example.test>", None)])
        )

    def test_noncanonical_text_keeps_original_replace_method(self) -> None:
        dropins: list[tuple[str, str]] = []

        class CustomText(str):
            __slots__ = ()

            @override
            def replace(self, old: str, new: str, count: SupportsIndex = -1, /) -> str:
                dropins.append((old, new))
                return super().replace(old, new, count)

        text = CustomText("<https://example.test>")
        self.assertEqual(converter.convert_link_format(text), ("https://example.test", True))
        self.assertEqual(dropins, [("<https://example.test>", "https://example.test")])


class SlackWorkspaceMentionsRustTest(TestCase):
    def test_real_import_formats_only_known_workspace_aliases(self) -> None:
        sample = "سلام <!here><!channel> <!everyone> / <!Here> <!channel|display>"
        expected = "سلام @**all**@**all** @**all** / <!Here> <!channel|display>"
        native = converter._replace_prepared_slack_workspace_mentions
        if native is None:
            self.assertEqual(
                converter.convert_to_zulip_markdown(sample, [], {}, {}), (expected, [], False)
            )
            return
        with patch.object(
            converter, "_replace_prepared_slack_workspace_mentions", wraps=native
        ) as witness:
            self.assertEqual(
                converter.convert_to_zulip_markdown(sample, [], {}, {}), (expected, [], False)
            )
        witness.assert_called_once()

    def test_literals_preserve_boundaries_surrogates_and_replace_subclasses(self) -> None:
        convert = converter.convert_slack_workspace_mentions
        native = converter._replace_prepared_slack_workspace_mentions
        rng = Random(477)
        tokens = [
            "<!everyone>",
            "<!channel>",
            "<!here>",
            " < ",
            ">",
            " > معنی",
            chr(0xD800),
            chr(0),
            "🌿",
            "",
        ]
        for _ in range(256):
            raw = "".join(rng.choices(tokens, k=rng.randrange(16)))
            with patch.object(converter, "_replace_prepared_slack_workspace_mentions", None):
                expected = convert(raw)
            self.assertEqual(convert(raw), expected)
        calls: list[str] = []

        class Custom(str):
            __slots__ = ()

            @override
            def replace(self, old: str, new: str, count: SupportsIndex = -1, /) -> str:
                calls.append(old)
                return Custom(super().replace(old, new, count))

        unusual = Custom("<!here>")
        self.assertEqual(convert(unusual), "@**all**")
        self.assertEqual(calls, ["<!everyone>", "<!channel>", "<!here>"])
        if native is not None:
            self.assertIsNone(native(unusual))
            unchanged = "فارسی 🌿"
            self.assertIs(native(unchanged), unchanged)

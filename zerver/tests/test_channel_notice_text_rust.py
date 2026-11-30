from unittest.mock import patch

from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.topic_link_util import get_stream_link_syntax
from zerver.views import streams


class ChannelNoticeTextRustTest(ZulipTestCase):
    def test_selected_channel_notices_preserve_translation_and_unicode_order(self) -> None:
        native = streams._format_prepared_channel_notice_text
        if native is None:
            self.skipTest("Native channel notice text formatter is unavailable")
        acting = self.example_user("cordelia")
        single = "{channel_name} \u060c {user_full_name} {{test}}"
        multiple = "{user_full_name}: \u0641\u0647\u0631\u0633\u062a"
        cases: tuple[set[str], ...] = (
            set(),
            {"name"},
            {"\u0633\u0644\u0627\u0645"},
            {"z", "a", "é", "\ud800", "\U0001f642"},
        )
        for names in cases:
            with patch.object(streams, "_format_prepared_channel_notice_text", None):
                reference = streams.format_channel_notification_message(
                    acting, names, single, multiple
                )
            with patch.object(
                streams, "_format_prepared_channel_notice_text", wraps=native
            ) as format_native:
                output = streams.format_channel_notification_message(
                    acting, names, single, multiple
                )
            format_native.assert_called_once()
            self.assertEqual(output, reference)

    def test_channel_notices_request_actor_once_before_template_error(self) -> None:
        actor = self.example_user("cordelia")
        with (
            patch.object(
                streams, "silent_mention_syntax_for_user", return_value="actor"
            ) as mention,
            self.assertRaises(KeyError),
        ):
            streams.format_channel_notification_message(actor, {"test"}, "{unknown}", "")
        mention.assert_called_once_with(actor)

    def test_created_channel_announcement_preserves_link_order_and_errors(self) -> None:
        native = streams._format_prepared_channel_announcement
        if native is None:
            self.skipTest("Native channel announcement formatter is unavailable")
        actor = self.example_user("cordelia")
        beta = self.make_stream("B ☃", realm=actor.realm)
        alpha = self.make_stream("A", realm=actor.realm)
        channels = [beta, alpha]
        template = "{new_channels} : {user_name} {{news}}"
        with patch.object(streams, "_format_prepared_channel_announcement", None):
            expected = streams._format_created_channel_announcement(template, actor, channels)
        with patch.object(
            streams, "_format_prepared_channel_announcement", wraps=native
        ) as formatter:
            actual = streams._format_created_channel_announcement(template, actor, channels)
        formatter.assert_called_once()
        self.assertEqual(actual, expected)
        self.assertLess(
            actual.index(get_stream_link_syntax(beta.id, beta.name)),
            actual.index(get_stream_link_syntax(alpha.id, alpha.name)),
        )
        log: list[str] = []

        def mention() -> str:
            log.append("actor")
            return "actor"

        def failing_link(_channel_id: int, name: str) -> str:
            log.append(name)
            raise ValueError

        for backend in (None, native):
            log.clear()
            with (
                patch.object(streams, "_format_prepared_channel_announcement", backend),
                patch.object(
                    streams, "silent_mention_syntax_for_user", side_effect=lambda _: mention()
                ),
                patch.object(streams, "get_stream_link_syntax", side_effect=failing_link),
                self.assertRaises(ValueError),
            ):
                streams._format_created_channel_announcement(template, actor, channels)
            self.assertEqual(log, ["actor", "B ☃"])

    def test_created_channel_intro_preserves_translated_heading_and_quote(self) -> None:
        native = streams._format_prepared_channel_intro_text
        if native is None:
            self.skipTest("Native channel intro text formatter is unavailable")
        actor = self.example_user("cordelia")
        template = "ترجمه {{عنوان}} {user_name}"
        for description in ("", "سلام\nA", "description \ud800"):
            with patch.object(streams, "_format_prepared_channel_intro_text", None):
                expected = streams._format_created_channel_intro(template, actor, description)
            with patch.object(
                streams, "_format_prepared_channel_intro_text", wraps=native
            ) as formatter:
                actual = streams._format_created_channel_intro(template, actor, description)
            formatter.assert_called_once()
            self.assertEqual(actual, expected)
            self.assertTrue(actual.endswith(f"\n```` quote\n{description}\n````"))
        for implementation in (None, native):
            with (
                patch.object(streams, "_format_prepared_channel_intro_text", implementation),
                patch.object(
                    streams, "silent_mention_syntax_for_user", return_value="actor"
                ) as mention,
                self.assertRaises(KeyError),
            ):
                streams._format_created_channel_intro("{unknown}", actor, "text")
            mention.assert_called_once_with(actor)

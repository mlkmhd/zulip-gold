from unittest.mock import patch

from zerver.lib.test_classes import ZulipTestCase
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

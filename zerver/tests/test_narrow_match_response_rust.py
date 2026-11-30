from unittest.mock import patch

import orjson

from zerver.lib import native_search_highlights
from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.topic import MATCH_TOPIC
from zerver.views import message_fetch


class NarrowMatchResponseRustTest(ZulipTestCase):
    def test_selected_match_order_and_partial_render_are_preserved(self) -> None:
        native = message_fetch._format_prepared_narrow_matches
        if native is None:
            self.skipTest("Native narrow matches formatter is unavailable")

        def samples() -> dict[int, dict[str, str]]:
            return {
                12: {"match_content": "سلام", MATCH_TOPIC: "one"},
                3: {"match_content": "two", MATCH_TOPIC: ""},
                2**70: {"match_content": "<b>three</b>", MATCH_TOPIC: "فارسی"},
            }

        for mobile in (False, True):
            expected_rows = samples()
            actual_rows = samples()
            with patch.object(message_fetch, "_format_prepared_narrow_matches", None):
                expected = message_fetch.format_narrow_matches(
                    expected_rows, use_mobile_links=mobile
                )
            actual = message_fetch.format_narrow_matches(actual_rows, use_mobile_links=mobile)
            self.assertEqual(orjson.dumps(actual), orjson.dumps(expected))
            self.assertIs(actual["12"], actual_rows[12])

        for formatter in (None, native):
            rows = samples()
            with (
                patch.object(message_fetch, "_format_prepared_narrow_matches", formatter),
                patch.object(
                    message_fetch, "render_plain_reply_links", side_effect=["first", ValueError]
                ) as render,
                self.assertRaises(ValueError),
            ):
                message_fetch.format_narrow_matches(rows, use_mobile_links=True)
            self.assertEqual([call.args[0] for call in render.call_args_list], ["سلام", "two"])
            self.assertEqual(rows[12]["match_content"], "first")
            self.assertEqual(rows[3]["match_content"], "two")

    def test_legacy_projection_preserves_selection_order_and_markup(self) -> None:
        native = native_search_highlights._assemble_legacy
        if native is None:
            self.skipTest("Native legacy narrow projector is unavailable")
        rows: list[tuple[int, str, str | None]] = [
            (7, "old", None),
            (5, "missing", None),
            (3, "draft", ""),
            (7, "latest &lt;", "<b>new</b>"),
            (9, "older", None),
        ]
        legacy = {7: ("earlier", "<p>old</p>"), 9: ("سلام", "<p>🙂</p>")}
        result = native_search_highlights.assemble_legacy(rows, legacy)
        assert result is not None
        self.assertEqual(list(result), [7, 3, 9])
        self.assertEqual(
            list(result.values()),
            [
                {"match_content": "<b>new</b>", MATCH_TOPIC: "latest &lt;"},
                {"match_content": "", MATCH_TOPIC: "draft"},
                {"match_content": "<p>🙂</p>", MATCH_TOPIC: "سلام"},
            ],
        )
        self.assertIsNone(native(rows, {7: ("incomplete",)}))

    def test_web_and_legacy_mobile_search_reply_links(self) -> None:
        user = self.example_user("cordelia")
        self.login_user(user)
        target = "#narrow/channel/999-hello/topic/near/123"
        body = f'[Othello | سلام]({user.realm.url}/{target} "zulip-message-reply")'
        message_id = self.send_stream_message(user, "Verona", content=body)
        params = {
            "msg_ids": orjson.dumps([message_id]).decode(),
            "narrow": orjson.dumps([{"operator": "has", "operand": "link"}]).decode(),
        }
        url = "/json/messages/matches_narrow"
        native = message_fetch._format_prepared_narrow_matches
        for user_agent in ("Mozilla/5.0", "ZulipMobile/1.2.3 (Android 4.5)"):
            with self.subTest(user_agent=user_agent):
                with patch.object(message_fetch, "_format_prepared_narrow_matches", None):
                    reference = self.client_get(url, params, HTTP_USER_AGENT=user_agent)
                if native is not None:
                    with patch.object(
                        message_fetch, "_format_prepared_narrow_matches", wraps=native
                    ) as witness:
                        response = self.client_get(url, params, HTTP_USER_AGENT=user_agent)
                    witness.assert_called_once()
                    self.assertEqual(response.content, reference.content)
                html = self.assert_json_success(reference)["messages"][str(message_id)][
                    "match_content"
                ]
                if user_agent.startswith("ZulipMobile"):
                    self.assertEqual(html, f'<p><a href="{target}">Othello · سلام</a></p>')
                else:
                    self.assertIn('class="message-reply-link"', html)

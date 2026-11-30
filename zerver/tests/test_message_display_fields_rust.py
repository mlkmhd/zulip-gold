import json
from typing import Any
from unittest.mock import patch

from typing_extensions import override

from zerver.lib import message
from zerver.lib.test_classes import ZulipTestCase


class MessageDisplayFieldsRustTest(ZulipTestCase):
    def test_display_fields_preserve_order_search_and_legacy_flag(self) -> None:
        native = message._apply_prepared_message_display_fields
        if native is None:
            self.skipTest("Native message display fields are unavailable")
        for initial in (
            [],
            ["mentioned"],
            ["stream_wildcard_mentioned"],
            ["topic_wildcard_mentioned"],
            ["topic_wildcard_mentioned", "stream_wildcard_mentioned", "wildcard_mentioned"],
        ):
            for search in (
                {},
                {7: {"match_content": "سلام <span>"}},
                {9: {"match_content": "Other item"}},
            ):
                expected_flags = list(initial)
                actual_flags = list(initial)
                expected = {"id": 7, "type": "stream"}
                if initial:
                    expected["match_content"] = "old"
                actual = expected.copy()
                with patch.object(message, "_apply_prepared_message_display_fields", None):
                    message._apply_message_display_fields(expected, expected_flags, search, 7)
                with patch.object(
                    message, "_apply_prepared_message_display_fields", wraps=native
                ) as apply:
                    message._apply_message_display_fields(actual, actual_flags, search, 7)
                apply.assert_called_once()
                self.assertEqual(json.dumps(actual), json.dumps(expected))
                self.assertEqual(actual_flags, expected_flags)
                self.assertIs(actual["flags"], actual_flags)

    def test_special_mapping_keeps_its_update_behavior(self) -> None:
        class SpecialMessage(dict[str, Any]):
            @override
            def update(self, *args: Any, **kwargs: Any) -> None:
                calls.append((args, kwargs))
                super().update(*args, **kwargs)

        calls: list[tuple[tuple[Any, ...], dict[str, Any]]] = []
        row = SpecialMessage(id=7)
        flags = ["stream_wildcard_mentioned"]
        with patch.object(
            message, "_apply_prepared_message_display_fields", side_effect=AssertionError
        ):
            # Subclasses must retain both calls and the original mutable flag list.
            message._apply_message_display_fields(row, flags, {7: {"match_content": ""}}, 7)
        self.assertEqual(calls, [((), {"flags": flags}), (({"match_content": ""},), {})])
        self.assertIs(row["flags"], flags)
        self.assertEqual(flags, ["stream_wildcard_mentioned", "wildcard_mentioned"])

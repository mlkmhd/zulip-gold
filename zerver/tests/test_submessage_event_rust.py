from unittest.mock import patch

import orjson

from zerver.actions import submessage
from zerver.lib.test_classes import ZulipTestCase


class SubmessageEventRustTest(ZulipTestCase):
    def test_poll_and_todo_payloads_remain_opaque_and_ordered(self) -> None:
        native = submessage._build_prepared_submessage_event
        if native is None:
            self.skipTest("Native submessage event builder is unavailable")
        for msg_type, content in (
            ("poll", '{"choice":"سلام 🙂","vote":true}'),
            ("todo", '{"name":"یادداشت","complete":false}'),
            ("other", ""),
        ):
            with self.subTest(msg_type=msg_type):
                with patch.object(submessage, "_build_prepared_submessage_event", None):
                    expected = submessage._build_submessage_event(msg_type, 5, 8, 2, content)
                with patch.object(
                    submessage, "_build_prepared_submessage_event", wraps=native
                ) as build:
                    actual = submessage._build_submessage_event(msg_type, 5, 8, 2, content)
                build.assert_called_once()
                self.assertEqual(
                    orjson.dumps(actual.model_dump()), orjson.dumps(expected.model_dump())
                )
                self.assertEqual(actual.content, content)

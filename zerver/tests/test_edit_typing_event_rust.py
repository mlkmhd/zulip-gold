from typing import Literal
from unittest.mock import patch

import orjson

from zerver.actions import typing
from zerver.lib.event_types import (
    RecipientFieldForTypingEditChannelMessage,
    RecipientFieldForTypingEditDirectMessage,
)
from zerver.lib.test_classes import ZulipTestCase


class EditTypingEventRustTest(ZulipTestCase):
    def test_start_and_stop_for_prepared_channel_and_direct_recipients(self) -> None:
        native = typing._build_prepared_edit_typing_event
        if native is None:
            self.skipTest("Native edit typing event builder is unavailable")
        recipients = (
            RecipientFieldForTypingEditChannelMessage(
                type="channel", channel_id=23, topic="سلام 🙂"
            ),
            RecipientFieldForTypingEditDirectMessage(type="direct", user_ids=[5, 4, 5]),
            RecipientFieldForTypingEditDirectMessage(type="direct", user_ids=[]),
        )
        operators: tuple[Literal["start"], Literal["stop"]] = ("start", "stop")
        for operator in operators:
            for recipient in recipients:
                with self.subTest(operator=operator, recipient=recipient):
                    with patch.object(typing, "_build_prepared_edit_typing_event", None):
                        expected = typing._build_edit_typing_event(operator, 5, 9, recipient)
                    with patch.object(
                        typing, "_build_prepared_edit_typing_event", wraps=native
                    ) as build:
                        event = typing._build_edit_typing_event(operator, 5, 9, recipient)
                    build.assert_called_once()
                    self.assertIs(type(event), type(expected))
                    self.assertEqual(
                        orjson.dumps(event.model_dump()), orjson.dumps(expected.model_dump())
                    )
                    self.assertEqual(event.model_dump()["recipient"], recipient.model_dump())

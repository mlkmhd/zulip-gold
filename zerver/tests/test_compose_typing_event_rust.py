from typing import Literal
from unittest.mock import patch

import orjson

from zerver.actions import typing
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Stream, UserProfile
from zerver.models.streams import get_stream


class ComposeTypingEventRustTest(ZulipTestCase):
    def test_channel_and_direct_payload_match_the_previous_typed_fields(self) -> None:
        native = typing._build_prepared_compose_typing_event
        if native is None:
            self.skipTest("Native compose typing event builder is unavailable")
        sender = self.example_user("hamlet")
        other = self.example_user("othello")
        stream = get_stream("Denmark", sender.realm)
        destinations: list[tuple[list[UserProfile], Stream | None, str | None]] = [
            ([other, sender, other], None, None),
            ([], None, None),
            ([], stream, "موضوع فارسی 🙂"),
            ([], stream, ""),
        ]
        operators: tuple[Literal["start"], Literal["stop"]] = ("start", "stop")
        for operator in operators:
            for recipients, channel, topic in destinations:
                with (
                    self.subTest(operator=operator, channel=channel, topic=topic),
                    patch.object(typing, "_build_prepared_compose_typing_event", None),
                ):
                    expected = typing._build_compose_typing_event(
                        operator, sender, recipients, stream=channel, topic=topic
                    )
                    with patch.object(
                        typing, "_build_prepared_compose_typing_event", wraps=native
                    ) as build:
                        actual = typing._build_compose_typing_event(
                            operator, sender, recipients, stream=channel, topic=topic
                        )
                    build.assert_called_once()
                    self.assertIs(type(actual), type(expected))
                    self.assertEqual(
                        orjson.dumps(actual.model_dump()), orjson.dumps(expected.model_dump())
                    )

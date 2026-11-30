from typing import Literal
from unittest.mock import patch

import orjson

from zerver.actions import reactions
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Message, Reaction


class ReactionEventRustTest(ZulipTestCase):
    def test_prepared_add_and_remove_events_preserve_exact_fields(self) -> None:
        native = reactions._build_prepared_reaction_event
        if native is None:
            self.skipTest("Native reaction event builder is unavailable")
        user = self.example_user("hamlet")
        message = Message(id=42)
        operators: tuple[Literal["add"], Literal["remove"]] = ("add", "remove")
        for name, code, reaction_type in (
            ("smile", "1f642", Reaction.UNICODE_EMOJI),
            ("یادداشت", "37", Reaction.REALM_EMOJI),
            ("zulip", "zulip", Reaction.ZULIP_EXTRA_EMOJI),
        ):
            row = Reaction(emoji_name=name, emoji_code=code, reaction_type=reaction_type)
            for op in operators:
                with self.subTest(op=op, reaction_type=reaction_type):
                    with patch.object(reactions, "_build_prepared_reaction_event", None):
                        expected = reactions._build_reaction_event(user, message, row, op)
                    with patch.object(
                        reactions, "_build_prepared_reaction_event", wraps=native
                    ) as build:
                        actual = reactions._build_reaction_event(user, message, row, op)
                    build.assert_called_once()
                    self.assertIs(type(actual), type(expected))
                    self.assertEqual(
                        orjson.dumps(actual.model_dump()), orjson.dumps(expected.model_dump())
                    )

# ruff: noqa: INP001
"""Check the reused Slack text converter through its Python interface."""

import json
import unittest
from pathlib import Path

from _zulip_backend import SlackDisplayContext


class SlackTextParity(unittest.TestCase):
    def test_legacy_text_fixtures(self) -> None:
        source = (
            Path(__file__).resolve().parents[2]
            / "zerver/tests/fixtures/slack_message_conversion.json"
        )
        converter = SlackDisplayContext([], [])
        for fixture in json.loads(source.read_text())["regular_tests"]:
            with self.subTest(name=fixture["name"]):
                self.assertEqual(
                    converter.convert(fixture["input"])[0], fixture["conversion_output"]
                )

    def test_reuse_workspace_references(self) -> None:
        converter = SlackDisplayContext([("U1", 540, "john", "John Doe")], [("C1", "general")])
        self.assertEqual(
            converter.convert("<@U1|john> <#C1|general>"),
            ("@**John Doe** #**general**", [540], False),
        )
        self.assertEqual(converter.convert("<@U1|wrong>"), ("<@U1|wrong>", [], False))
        self.assertEqual(
            converter.convert("<@U1> <mailto:john@example.test>"),
            ("@**John Doe** mailto:john@example.test", [540], True),
        )

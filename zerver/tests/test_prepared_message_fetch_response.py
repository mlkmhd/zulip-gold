from itertools import product
from typing import Any
from unittest.mock import patch

import orjson
from django.test import SimpleTestCase

from zerver.lib import native_search_highlights
from zerver.views import message_fetch


class PreparedMessageFetchResponseTest(SimpleTestCase):
    def test_fetch_envelope_matches_python_bytes_and_keeps_messages(self) -> None:
        native = message_fetch._assemble_fetch_response
        if native is None:
            self.skipTest("Rust fetch envelope is unavailable")
        messages = [{"id": 55, "content": "سلام", "flags": ["read"]}]
        for history, found, oldest, newest, explicit in product((False, True), repeat=5):
            for anchor in (None, 0, 55, 2**53 - 1):
                with patch.object(message_fetch, "_assemble_fetch_response", None):
                    expected = message_fetch.assemble_fetch_response(
                        messages,
                        history_limited=history,
                        found_anchor=found,
                        found_oldest=oldest,
                        found_newest=newest,
                        anchor=anchor,
                        explicit_ids=explicit,
                    )
                actual = message_fetch.assemble_fetch_response(
                    messages,
                    history_limited=history,
                    found_anchor=found,
                    found_oldest=oldest,
                    found_newest=newest,
                    anchor=anchor,
                    explicit_ids=explicit,
                )
                self.assertIs(actual["messages"], messages)
                self.assertEqual(orjson.dumps(actual), orjson.dumps(expected))
                self.assertEqual("anchor" in actual, not explicit)

    def test_selected_orm_search_layouts_match_python(self) -> None:
        if native_search_highlights._assemble_selected is None:
            self.skipTest("Rust selected search projection is unavailable")
        rows: list[tuple[Any, ...]] = [
            (1, "موضوع", "<p>سلام</p>", [(3, 4)], [(0, 2)]),
            (2, 32, "Café", "<p>💛 emoji</p>", [(3, 1)], [(0, 2)]),
        ]
        with patch.object(native_search_highlights, "_backend", None):
            expected = message_fetch.get_search_fields_batch(
                (row[0], row[-3], row[-4], row[-2], row[-1]) for row in rows
            )
        self.assertEqual(native_search_highlights.assemble_selected(rows), expected)
        self.assertIsNone(native_search_highlights.assemble_selected([(1, "unexpected")]))

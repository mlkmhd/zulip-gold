from itertools import product
from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.lib import display_recipient
from zerver.lib.test_classes import ZulipTestCase


class StreamRecipientIndexRustTest(SimpleTestCase):
    def test_index_preserves_lookup_order_duplicates_and_python_integer_objects(self) -> None:
        backend = display_recipient._rust_display_recipient_stream_index
        if backend is None:
            self.skipTest("Rust stream recipient index unavailable")
        pool = (
            (1, 2, 11),
            (1, 2, 12),
            (2, 2, 21),
            (1 << 80, 2, -(1 << 100)),
            (-(1 << 100), 2, 1 << 80),
        )
        for included in product((False, True), repeat=len(pool)):
            rows = {row for row, keep in zip(pool, included, strict=True) if keep}
            with patch.object(display_recipient, "_rust_display_recipient_stream_index", None):
                expected, expected_ids = display_recipient._index_stream_recipients(rows)
            with patch.object(
                backend,
                "index_prepared_stream_recipients",
                wraps=backend.index_prepared_stream_recipients,
            ) as witness:
                actual, actual_ids = display_recipient._index_stream_recipients(rows)
            witness.assert_called_once_with(rows)
            self.assertIsNotNone(backend.index_prepared_stream_recipients(rows))
            self.assertEqual(list(actual.items()), list(expected.items()))
            self.assertEqual(
                [id(value) for value in actual_ids], [id(value) for value in expected_ids]
            )

    def test_index_leaves_integer_subclass_behavior_to_python(self) -> None:
        backend = display_recipient._rust_display_recipient_stream_index

        class CustomInt(int):
            pass

        row = (CustomInt(10), 2, 100)
        if backend is not None:
            self.assertIsNone(backend.index_prepared_stream_recipients({row}))
        mapping, recipient_ids = display_recipient._index_stream_recipients({row})
        self.assertEqual(mapping, {10: 100})
        self.assertIs(recipient_ids[0], row[0])


class StreamRecipientIndexFetchRustTest(ZulipTestCase):
    def test_message_fetch_reuses_cached_names_and_calls_native_index(self) -> None:
        backend = display_recipient._rust_display_recipient_stream_index
        if backend is None:
            self.skipTest("Rust stream recipient index unavailable")
        user = self.example_user("hamlet")
        self.login_user(user)
        first = self.send_stream_message(user, self.subscribe(user, "Verona").name, "one")
        second = self.send_stream_message(user, self.subscribe(user, "Denmark").name, "two")

        def fetch() -> list[tuple[int, str]]:
            response = self.client_get("/json/messages", {"message_ids": f"[{first}, {second}]"})
            return [
                (message["id"], message["display_recipient"])
                for message in self.assert_json_success(response)["messages"]
            ]

        with patch.object(display_recipient, "_rust_display_recipient_stream_index", None):
            expected = fetch()
        with patch.object(
            backend,
            "index_prepared_stream_recipients",
            wraps=backend.index_prepared_stream_recipients,
        ) as witness:
            self.assertEqual(fetch(), expected)
        self.assertEqual(expected, [(first, "Verona"), (second, "Denmark")])
        self.assertTrue(any(len(call.args[0]) == 2 for call in witness.call_args_list))

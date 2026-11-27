from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.lib import native_user_message_flags


class PreparedFetchDefaultLabelsTest(SimpleTestCase):
    def test_preserves_receipts_order_and_separate_default_lists(self) -> None:
        native = native_user_message_flags._fill_prepared_fetch_default_labels
        if native is None:
            self.skipTest("Rust message fetch defaults are unavailable")
        original = ["starred"]
        for historical in (False, True):
            flags = {2: original}
            with patch.object(
                native_user_message_flags, "_fill_prepared_fetch_default_labels", None
            ):
                expected = flags.copy()
                native_user_message_flags.fill_fetch_default_labels(
                    [3, 2, 1, 3, 2**100], expected, historical=historical
                )
            with patch.object(
                native_user_message_flags, "_fill_prepared_fetch_default_labels", wraps=native
            ) as witness:
                native_user_message_flags.fill_fetch_default_labels(
                    [3, 2, 1, 3, 2**100], flags, historical=historical
                )
            witness.assert_called_once()
            self.assertEqual(flags, expected)
            self.assertEqual(list(flags), [2, 3, 1, 2**100])
            self.assertIs(flags[2], original)
            self.assertIsNot(flags[1], flags[3])

    def test_default_labels_remain_available_without_the_extension(self) -> None:
        with patch.object(native_user_message_flags, "_fill_prepared_fetch_default_labels", None):
            flags: dict[int, list[str]] = {1: []}
            native_user_message_flags.fill_fetch_default_labels([1, 2], flags, historical=True)
            self.assertEqual(flags, {1: [], 2: ["read", "historical"]})

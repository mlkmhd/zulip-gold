from itertools import product
from typing import SupportsIndex
from unittest.mock import patch

from django.test import SimpleTestCase
from typing_extensions import override

from zerver.lib import message


class ContentTruncationRustTest(SimpleTestCase):
    def test_native_content_truncation_preserves_unicode_and_negative_slice_stops(self) -> None:
        backend = message._rust_content_truncation
        if backend is None:
            self.skipTest("Rust prepared content truncation unavailable")
        for text, limit, suffix in product(
            ("", "abcde", "آ😀ب", "a\ud800𝄞b", "\x00e\u0301🌱"),
            (*range(-6, 9), -(1 << 63), (1 << 63) - 1),
            ("", ".", "…", "ز\udfff", "longer suffix"),
        ):
            with patch.object(message, "_rust_content_truncation", None):
                expected = message.truncate_content(text, limit, suffix)
            direct = backend.truncate_prepared_content(text, limit, suffix)
            self.assertIsNotNone(direct)
            self.assertEqual(direct, expected)
            self.assertEqual(message.truncate_content(text, limit, suffix), expected)
            if len(text) <= limit:
                self.assertIs(direct, text)

    def test_huge_integer_and_subclass_keep_python_behavior(self) -> None:
        class CustomText(str):
            __slots__ = ()

            @override
            def __getitem__(self, index: SupportsIndex | slice, /) -> str:
                return "original slicing behavior"

        text = CustomText("abcde")
        self.assertEqual(message.truncate_content(text, 2, "."), "original slicing behavior.")
        self.assertEqual(message.truncate_content("abcde", -(1 << 100), "…"), "…")
        self.assertEqual(message.truncate_content("abcde", 1 << 100, "…"), "abcde")

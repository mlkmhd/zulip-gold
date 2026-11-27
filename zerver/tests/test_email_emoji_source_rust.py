from itertools import product
from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.lib import email_notifications


class EmailEmojiSourceRustTest(SimpleTestCase):
    def test_native_code_matches_python_unicode_class_tokens(self) -> None:
        backend = email_notifications._rust_email_emoji_source
        if backend is None:
            self.skipTest("Rust email emoji source unavailable")

        for separator, code, head in product(
            (" ", "\n", "\x1c", "\xa0", "\u2028", "\u200b", ""),
            ("1f431", "گربه🙂", "x\ud800z", "emoji-abc", ""),
            ("emoji some emoji-", "nonemoji-", "emoji- emoji-", "emoji "),
        ):
            classes = head + code + separator + "emoji-1f604"
            with patch.object(email_notifications, "_rust_email_emoji_source", None):
                expected = email_notifications._email_emoji_code(classes)
            self.assertEqual(backend.extract_email_emoji_code(classes), expected)
            self.assertEqual(email_notifications._email_emoji_code(classes), expected)
        self.assertIsNone(backend.extract_email_emoji_code("emoji- \u3000"))
        with self.assertRaises(AssertionError):
            email_notifications._email_emoji_code("emoji- \u3000")

    def test_native_source_keeps_static_prefix_and_token_verbatim(self) -> None:
        backend = email_notifications._rust_email_emoji_source
        if backend is None:
            self.skipTest("Rust email emoji source unavailable")

        for base, emojiset, code in product(
            ("", "/static/", "https://assets.example/static/"),
            ("google", "twitter", "مجموعه"),
            ("1f431", "🙂", "a\udfff"),
        ):
            with patch.object(email_notifications, "_rust_email_emoji_source", None):
                expected = email_notifications._email_emoji_image_source(base, emojiset, code)
            self.assertEqual(backend.format_email_emoji_source(base, emojiset, code), expected)
            self.assertEqual(
                email_notifications._email_emoji_image_source(base, emojiset, code), expected
            )
        self.assertIsNone(backend.format_email_emoji_source(None, "google", "1f431"))
        with patch.object(email_notifications, "_rust_email_emoji_source", None):
            expected = email_notifications._email_emoji_image_source(None, "google", "1f431")
        self.assertEqual(
            email_notifications._email_emoji_image_source(None, "google", "1f431"), expected
        )

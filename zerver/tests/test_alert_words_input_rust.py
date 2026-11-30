from unittest.mock import patch

from django.test import SimpleTestCase
from typing_extensions import override

from zerver.views import alert_words


class AlertWordsInputRustTest(SimpleTestCase):
    def test_clean_preserves_python_whitespace_and_input_order(self) -> None:
        native = alert_words._clean_prepared_django_alert_words
        if native is None:
            self.skipTest("Native alert word normalization is unavailable")
        separators = [" ", "\t", "\n", "\x1c", "\x1d", "\x1e", "\x1f", "\x85", "\u2003"]
        unchanged = "بدون تغییر 🧩"
        words = [*separators, unchanged, *[c + "نمونه" + c for c in separators], "\u200b"]
        with patch.object(alert_words, "_clean_prepared_django_alert_words", None):
            expected = alert_words.clean_alert_words(words)
        with patch.object(alert_words, "_clean_prepared_django_alert_words", wraps=native) as clean:
            actual = alert_words.clean_alert_words(words)
            clean.assert_called_once_with(words)
        self.assertEqual(actual, expected)
        self.assertIs(actual[0], unchanged)

    def test_declines_surrogates_and_subclasses_without_side_effects(self) -> None:
        native = alert_words._clean_prepared_django_alert_words
        if native is None:
            self.skipTest("Native alert word normalization is unavailable")

        class Custom(str):
            __slots__ = ()

            @override
            def strip(self, chars: str | None = None, /) -> str:
                return "subclass result"

        words = ["\ud800 ", Custom("original")]
        self.assertIsNone(native(words[:1]))
        self.assertIsNone(native(words[1:]))
        self.assertEqual(alert_words.clean_alert_words(words), ["\ud800", "subclass result"])

from itertools import product
from unittest.mock import patch

from django.test import SimpleTestCase
from typing_extensions import override

from zerver.lib import email_notifications as app


class MissedGroupEmailTitleRustTest(SimpleTestCase):
    def test_name_order_punctuation_and_elision_match_the_reference(self) -> None:
        native = app._format_missed_group_email_title
        if native is None:
            self.skipTest("Rust group email title unavailable")
        for first, second in product(("", "A", "مهدی🧪", "é", "e\u0301", "A, and B"), repeat=2):
            for extra in ([], ["X"], ["Y", "Z"], ["", "Y", "Z", "X"]):
                names = [first, second, *extra]
                with patch.object(app, "_format_missed_group_email_title", None):
                    expected = app._missed_group_email_title(names)
                self.assertEqual(native(names), expected)
                self.assertEqual(app._missed_group_email_title(names), expected)
        self.assertIsNone(native(["single"]))

    def test_preserves_custom_class_and_surrogate_names(self) -> None:
        class RichName(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "Formatted"

        self.assertEqual(
            app._missed_group_email_title(["α", RichName("raw"), "β"]), "α, Formatted, and β"
        )
        self.assertEqual(app._missed_group_email_title(["a", "\ud800"]), "a and \ud800")

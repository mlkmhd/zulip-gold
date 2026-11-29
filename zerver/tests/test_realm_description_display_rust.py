from unittest import TestCase
from unittest.mock import patch

from typing_extensions import override

from zerver.lib import realm_description as description


class RealmDescriptionDisplayRustTest(TestCase):
    def test_native_and_reference_match_for_empty_and_nonempty_html(self) -> None:
        class UnusualText(str):
            __slots__ = ()

            @override
            def __len__(self) -> int:
                return 0

        html = "<p>سلام &amp; <em>sample</em></p>"
        for value in ("", html, " ", UnusualText(html), "\ud800"):
            with self.subTest(value=value):
                with patch.object(description, "_display_prepared_realm_description", None):
                    expected = description._display_realm_description(value)
                result = description._display_realm_description(value)
                self.assertIs(result, expected)
        self.assertEqual(
            description._display_realm_description(""),
            "<p>The coolest place in the universe.</p>",
        )

    def test_event_keeps_explicit_empty_fields(self) -> None:
        for raw, rendered in (("", ""), ("**سلام**", "<p><strong>سلام</strong></p>")):
            with self.subTest(raw=raw, rendered=rendered):
                with patch.object(description, "_build_prepared_realm_description_event", None):
                    expected = description.get_realm_description_event_data(raw, rendered)
                result = description.get_realm_description_event_data(raw, rendered)
                self.assertEqual(result, expected)
                self.assertEqual(
                    result.model_dump(exclude_unset=True),
                    {"description": raw, "rendered_description": rendered},
                )

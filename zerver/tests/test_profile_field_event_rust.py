from unittest import TestCase
from unittest.mock import patch

from typing_extensions import override

from zerver.actions import custom_profile_fields


class ProfileFieldEventRustTest(TestCase):
    def test_event_payload_distinguishes_empty_rendered_value(self) -> None:
        class HiddenRenderedText(str):
            __slots__ = ()

            @override
            def __len__(self) -> int:
                return 0

        render = custom_profile_fields._custom_profile_field_event_data
        for raw, html in (
            (None, None),
            ("", ""),
            ("سلام", "<p>سلام</p>"),
            ("legacy", HiddenRenderedText("future")),
            ("", " "),
        ):
            with self.subTest(raw=raw, html=html):
                with patch.object(
                    custom_profile_fields, "_build_prepared_profile_field_event", None
                ):
                    expected = render(5, raw, html)
                result = render(5, raw, html)
                self.assertEqual(
                    result.model_dump(exclude_unset=True), expected.model_dump(exclude_unset=True)
                )
                self.assertEqual(result.model_fields_set, expected.model_fields_set)
                self.assertEqual("rendered_value" in result.model_fields_set, bool(html))
                self.assertIn("value", result.model_fields_set)

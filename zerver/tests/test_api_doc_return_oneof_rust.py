from typing import Any
from unittest import TestCase
from unittest.mock import patch

from markdown import Markdown

from zerver.lib.markdown import api_return_values_table_generator as returns


class APIDocReturnOneOfRustTest(TestCase):
    def test_nested_alternatives_preserve_output_and_indentation(self) -> None:
        renderer = returns.APIReturnValuesTablePreprocessor(Markdown(), {})
        fields = {"count": {"description": "A count", "type": "integer"}}
        schema: dict[str, Any] = {
            "oneOf": [
                {"type": "object", "description": "A **map**", "properties": fields},
                {"type": "array", "items": {"properties": fields}},
                {
                    "type": "array",
                    "items": {"oneOf": [{"type": "string", "description": "Inner"}]},
                },
                {
                    "type": "object",
                    "additionalProperties": {
                        "type": "object",
                        "description": "Dictionary entry",
                        "properties": fields,
                    },
                },
                {"type": "object", "additionalProperties": False},
            ]
        }

        for spacing in (-12, 0, 4, 8, 16):
            with self.subTest(spacing=spacing):
                with patch.object(returns, "_rust_render_prepared_api_return_oneof", None):
                    expected = renderer.render_oneof_block(schema, spacing)
                actual = renderer.render_oneof_block(schema, spacing)
                self.assertEqual(actual, expected)
                block_count = len(actual)
                self.assertEqual(block_count, 6)
                self.assertIn("A **map**", actual[0])
                self.assertIn("Inner", actual[3])
                self.assertIn("Dictionary entry", actual[4])

    def test_callback_failure_stops_before_later_variant(self) -> None:
        renderer = returns.APIReturnValuesTablePreprocessor(Markdown(), {})
        schema = {
            "oneOf": [
                {"type": "string", "description": "first"},
                {"type": "string", "description": "must not be reached"},
            ]
        }
        with (
            patch.object(returns, "generate_data_type", return_value="string") as get_type,
            patch.object(renderer, "render_desc", side_effect=ValueError("first failed")),
            self.assertRaisesRegex(ValueError, "first failed"),
        ):
            renderer.render_oneof_block(schema, 4)
        get_type.assert_called_once_with(schema["oneOf"][0])

    def test_default_dispatch_and_legacy_spacing_type(self) -> None:
        native = returns._rust_render_prepared_api_return_oneof
        if native is None:
            self.skipTest("requires the current native response alternative renderer")

        class Spacing(int):
            pass

        renderer = returns.APIReturnValuesTablePreprocessor(Markdown(), {})
        with patch.object(returns, "_rust_render_prepared_api_return_oneof", wraps=native) as rust:
            self.assertEqual(renderer.render_oneof_block({"oneOf": []}, 4), [])
            self.assertEqual(renderer.render_oneof_block({"oneOf": []}, Spacing(4)), [])
        self.assertEqual(rust.call_count, 1)

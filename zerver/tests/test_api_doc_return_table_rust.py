from typing import Any
from unittest import TestCase
from unittest.mock import patch

from markdown import Markdown

from zerver.lib.markdown import api_return_values_table_generator as responses


class APIDocReturnTableRustTest(TestCase):
    def test_response_tree_keeps_nested_order_and_ignored_fields(self) -> None:
        renderer = responses.APIReturnValuesTablePreprocessor(Markdown(), {})
        field = {"type": "string", "description": " فارسی &\nsecond line "}
        table = {
            "result": None,
            "msg": None,
            "ignored_parameters_unsupported": None,
            "ordinary": field,
            "choice": {"description": "Choice", "oneOf": [field]},
            "nested": {
                "type": "object",
                "description": "Nested",
                "properties": {"key": field},
                "additionalProperties": {
                    "type": "object",
                    "description": "Dynamic",
                    "additionalProperties": {
                        "type": "object",
                        "description": "Nested dynamic",
                        "properties": {"inside": field},
                    },
                },
                "items": {"type": "object", "properties": {"item": field}},
            },
        }
        for spacing in (-12, 0, 8):
            with self.subTest(spacing=spacing):
                with patch.object(responses, "_rust_render_prepared_api_return_table", None):
                    reference = renderer.render_table(table, spacing)
                self.assertEqual(renderer.render_table(table, spacing), reference)
                row_count = len(reference)
                self.assertEqual(row_count, 9)
                self.assertIn("Nested dynamic", reference[-3])
                self.assertIn("`item`", reference[-1])

    def test_original_validation_error_precedes_rendering_and_next_field(self) -> None:
        renderer = responses.APIReturnValuesTablePreprocessor(Markdown(), {})
        table = {"first": {"type": "string", "description": "first"}, "later": {}}
        with (
            patch.object(
                responses, "check_deprecated_consistency", side_effect=ValueError("first")
            ),
            patch.object(renderer, "render_desc") as render,
            self.assertRaisesRegex(ValueError, "^first$"),
        ):
            renderer.render_table(table, 0)
        render.assert_not_called()

    def test_default_route_uses_native_and_preserves_dict_subclasses(self) -> None:
        native = responses._rust_render_prepared_api_return_table
        if native is None:
            self.skipTest("requires the current native response table renderer")

        class WithItems(dict[str, Any]):
            pass

        renderer = responses.APIReturnValuesTablePreprocessor(Markdown(), {})
        with patch.object(responses, "_rust_render_prepared_api_return_table", wraps=native) as run:
            self.assertEqual(renderer.render_table({}, 0), [])
            self.assertEqual(renderer.render_table(WithItems(), 0), [])
        self.assertEqual(run.call_count, 1)

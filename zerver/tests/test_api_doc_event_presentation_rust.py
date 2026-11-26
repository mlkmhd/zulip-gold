from collections import OrderedDict
from unittest import TestCase
from unittest.mock import patch

from markdown import Markdown

from zerver.lib.markdown import api_return_values_table_generator as responses


class APIDocEventPresentationRustTest(TestCase):
    def test_event_section_unicode_op_and_example_preserve_output(self) -> None:
        renderer = responses.APIReturnValuesTablePreprocessor(Markdown(), {})
        for op_type in (None, "", "به‌روزرسانی"):
            with self.subTest(op_type=op_type):
                data = responses.EventData(
                    "آزمایشی",
                    "توضیح\nSecond line",
                    {"name": {"type": "string", "description": "Name"}},
                    '{"sample": "ی"}',
                    op_type,
                )
                with patch.object(responses, "_rust_render_prepared_api_event_strings", None):
                    reference = renderer.generate_event_strings(data)
                self.assertEqual(renderer.generate_event_strings(data), reference)
                self.assertIn("آزمایشی", reference[0])
                self.assertEqual(reference[-3], data.example)

    def test_index_retains_insertion_order_and_sorts_ops_in_place(self) -> None:
        renderer = responses.APIReturnValuesTablePreprocessor(Markdown(), {})
        ordered = OrderedDict([("z", ["ü", "b", "a", "a"]), ("a", []), ("y", ["e"])])
        with patch.object(responses, "_rust_render_prepared_api_events_index", None):
            reference = renderer.generate_events_table(
                OrderedDict((key, list(value)) for key, value in ordered.items())
            )
        self.assertEqual(renderer.generate_events_table(ordered), reference)
        self.assertEqual(ordered["z"], ["a", "a", "b", "ü"])

    def test_real_event_render_dispatches_both_native_functions(self) -> None:
        section = responses._rust_render_prepared_api_event_strings
        index = responses._rust_render_prepared_api_events_index
        if section is None or index is None:
            self.skipTest("requires current native event presentation functions")
        renderer = responses.APIReturnValuesTablePreprocessor(Markdown(), {})
        # Exercise the real /events docs through all rendering layers.
        with (
            patch.object(responses, "_rust_render_prepared_api_event_strings", wraps=section) as s,
            patch.object(responses, "_rust_render_prepared_api_events_index", wraps=index) as i,
        ):
            actual = renderer._render_macro_document("/events:get")
        self.assertGreater(s.call_count, 1)
        self.assertEqual(i.call_count, 1)
        self.assertTrue(actual)

from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.lib import widget
from zerver.models import SubMessage


class WidgetPersistenceRustTest(SimpleTestCase):
    def test_native_reads_string_tags_and_defers_unhandled_payloads(self) -> None:
        read = widget._read_prepared_widget_type
        if read is None:
            self.skipTest("Native widget type reader is unavailable")
        self.assertEqual(read('{"widget_type":"poll","widget_type":"todo"}'), "todo")
        self.assertEqual(read('{"widget_type":""}'), "")
        self.assertEqual(read('{"widget_type":"نمایش 🧩"}'), "نمایش 🧩")
        for value in ('{"widget_type":7}', "null", "broken", '{"extra_data":"task"}'):
            self.assertIsNone(read(value))
        self.assertIsNone(read('{"widget_type":"poll","text":"\\ud800"}'))

    def test_exact_stored_json_and_saved_row_order(self) -> None:
        dump = widget._dump_prepared_widget_content
        rows = widget._build_prepared_widget_rows
        if dump is None or rows is None:
            self.skipTest("Native widget persistence formatters are unavailable")

        data = {"question": "پرسش 🧩", "options": ["first", "second", "matched \ud800"]}
        with patch.object(widget, "_dump_prepared_widget_content", None):
            expected = widget._dump_widget_content("poll", data)
        with patch.object(widget, "_dump_prepared_widget_content", wraps=dump) as native:
            self.assertEqual(widget._dump_widget_content("poll", data), expected)
            native.assert_called_once()
            with self.assertRaises(TypeError):
                widget._dump_widget_content("poll", object())

        saved = SubMessage(id=99, message_id=3, sender_id=5, msg_type="widget", content=expected)
        with patch.object(widget, "_build_prepared_widget_rows", None):
            reference = widget._saved_widget_rows(saved)
        with patch.object(widget, "_build_prepared_widget_rows", wraps=rows) as native:
            result = widget._saved_widget_rows(saved)
            native.assert_called_once_with(saved)
        self.assertEqual(list(result[0].items()), list(reference[0].items()))

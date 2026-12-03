from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.opsgenie import view as opsgenie
from zerver.webhooks.splunk import view as splunk


class PreparedSearchAndIncidentNoticesRustTest(TestCase):
    def test_splunk_preserves_raw_text(self) -> None:
        for raw in ("", "آزمایش\nنمونه\n", "\ud800"):
            values = ("search", "https://example.test", "host", "source", raw)
            with self.subTest(raw=raw):
                with patch.object(splunk, "_render_prepared_splunk", None):
                    reference = splunk._render_notice(*values)
                if callable(splunk._render_prepared_splunk) and raw != "\ud800":
                    self.assertEqual(splunk._render_prepared_splunk(*values), reference)
                self.assertEqual(splunk._render_notice(*values), reference)

    def test_opsgenie_preserves_region_and_prepared_lines(self) -> None:
        for region in ("", "eu."):
            for lines in ("", "* **Tags**: sample\n", "آزمایش\n\n", "\ud800"):
                values = ("integration", region, "alert", "Create", lines)
                with self.subTest(region=region, lines=lines):
                    with patch.object(opsgenie, "_render_prepared_opsgenie", None):
                        reference = opsgenie._render_notice(*values)
                    if callable(opsgenie._render_prepared_opsgenie) and lines != "\ud800":
                        self.assertEqual(opsgenie._render_prepared_opsgenie(*values), reference)
                    self.assertEqual(opsgenie._render_notice(*values), reference)

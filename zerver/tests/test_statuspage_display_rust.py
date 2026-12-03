from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.statuspage import view


class StatuspageDisplayRustTest(TestCase):
    def test_prepared_incident_and_component_match_python(self) -> None:
        for arguments in (
            ("incident", "دیتابیس", "توضیح", "حل شد", "خط اول\nخط دوم"),
            ("component", "queue [west]", "", "operational", ""),
            ("incident", "unsupported\ud800", "page", "identified", ""),
        ):
            with self.subTest(arguments=arguments):
                with patch.object(view, "_render_prepared_statuspage_update", None):
                    reference = view._render_update(*arguments)
                self.assertEqual(view._render_update(*arguments), reference)
        native = view._render_prepared_statuspage_update
        if native is not None:
            self.assertEqual(
                native(("incident", "service", "page", "resolved", "")),
                ("service: page", "**service**:\n* State: **resolved**\n* Description: "),
            )
            self.assertIsNone(native(("unknown", "service", "page", "", "")))

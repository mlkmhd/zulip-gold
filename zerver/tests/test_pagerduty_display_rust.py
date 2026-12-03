from unittest import TestCase

from zerver.webhooks.pagerduty import view


class PagerDutyDisplayRustTest(TestCase):
    def test_incident_variants_match_python(self) -> None:
        for title in ("", "آزمایش\nنمونه", "\ud800", 42):
            for template, variant in view._BODY_VARIANTS.items():
                values: view.FormatDictType = {
                    "incident_num_title": title,
                    "incident_url": "https://example.test/incident",
                    "action": "assigned",
                    "assignee_info": "[someone](https://example.test/user)",
                    "agent_info": "[agent](https://example.test/agent)",
                    "service_name": "سرویس",
                    "service_url": "https://example.test/service",
                }
                with self.subTest(variant=variant, title=title):
                    expected = template.format(**values)
                    if callable(view._render_prepared_pagerduty) and title in ("", "آزمایش\nنمونه"):
                        self.assertEqual(view._render_prepared_pagerduty(variant, values), expected)
                    self.assertEqual(view._render_incident_body(template, values), expected)

    def test_unneeded_fields_are_not_required(self) -> None:
        values: view.FormatDictType = {
            "incident_num_title": "synthetic",
            "incident_url": "https://example.test",
        }
        self.assertEqual(
            view._render_incident_body(view.INCIDENT_RESOLVED, values),
            view.INCIDENT_RESOLVED.format(**values),
        )
        with self.assertRaisesRegex(KeyError, "agent_info"):
            view._render_incident_body(view.INCIDENT_RESOLVED_WITH_AGENT, values)

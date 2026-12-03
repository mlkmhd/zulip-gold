from unittest import TestCase

from zerver.webhooks.freshdesk import view


class FreshdeskDisplayRustTest(TestCase):
    def test_prepared_notice_parity(self) -> None:
        for actor in ("آزمایش", "", "\ud800"):
            for note_type in ("public", "private"):
                fields = {
                    "name": actor,
                    "email": "sample@example.test",
                    "ticket_id": "11",
                    "ticket_url": "https://example.test/tickets/11",
                    "note_type": note_type,
                    "property_name": "Priority",
                    "old": "",
                    "new": "Urgent",
                    "description": "First line\nخط دوم",
                    "type": "Incident",
                    "priority": "High",
                    "status": "Pending",
                }
                for template, variant in view._BODY_VARIANTS.items():
                    expected = template.format(**fields)
                    with self.subTest(actor=actor, note_type=note_type, variant=variant):
                        if callable(view._render_prepared_freshdesk) and actor != "\ud800":
                            self.assertEqual(
                                view._render_prepared_freshdesk(variant, fields), expected
                            )
                        self.assertEqual(view._render_notice(template, **fields), expected)

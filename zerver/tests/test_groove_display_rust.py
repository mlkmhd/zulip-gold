from unittest import TestCase

from zerver.webhooks.groove import view


class GrooveDisplayRustTest(TestCase):
    def test_prepared_notice_parity(self) -> None:
        for actor in ("آزمایش", "", "\ud800"):
            for number in ("0001", 0, -(1 << 130)):
                fields = {
                    "number": number,
                    "title": "عنوان",
                    "app_url": "https://example.test/tickets/11",
                    "app_ticket_url": "https://example.test/tickets/11",
                    "customer_name": actor,
                    "summary": "First line\nخط دوم",
                    "state": "open",
                    "assignee_info": actor,
                    "actor": actor,
                    "action": "replied to",
                    "plain_text_body": "First line\nخط دوم",
                }
                for template, variant in view._BODY_VARIANTS.items():
                    expected = template.format(**fields)
                    with self.subTest(actor=actor, number=number, variant=variant):
                        if callable(view._render_prepared_groove) and actor != "\ud800":
                            self.assertEqual(
                                view._render_prepared_groove(variant, fields), expected
                            )
                        self.assertEqual(view._render_notice(template, **fields), expected)

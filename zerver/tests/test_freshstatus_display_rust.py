from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.freshstatus import view


class FreshstatusDisplayRustTest(TestCase):
    def test_prepared_service_list_and_trim_match_python(self) -> None:
        cases: tuple[list[dict[str, str]], ...] = (
            [],
            [{"service_name": "وب\u001c\u2003"}],
            [{"service_name": ""}],
            [{}],
            [{"service_name": "surrogate\ud800"}],
            [{"service_name": "وب\n"}] * 6,
        )
        for names in cases:
            with self.subTest(names=names):
                with patch.object(view, "_render_prepared_freshstatus_services", None):
                    reference = view.get_services_content(names)
                self.assertEqual(view.get_services_content(names), reference)

    def test_all_body_forms_match_python(self) -> None:
        fields = {
            "title": "عنوان",
            "message": "",
            "event_type": "UNKNOWN",
            "description": "الف\nب",
            "start_time": "1",
            "scheduled_start_time": "2",
            "scheduled_end_time": "3",
            "affected_services": "* web",
        }
        for kind in view.BODY_TEMPLATES:
            with self.subTest(kind=kind):
                with patch.object(view, "_render_prepared_freshstatus", None):
                    reference = view._render_event(kind, **fields)
                self.assertEqual(view._render_event(kind, **fields), reference)

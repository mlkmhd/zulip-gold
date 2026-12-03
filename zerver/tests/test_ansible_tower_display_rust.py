from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.ansibletower import view


class AnsibleTowerDisplayRustTest(TestCase):
    def test_prepared_hosts_keep_stable_unicode_order(self) -> None:
        for rows in (
            [],
            [
                {"hostname": "شبکه", "status": "Failed"},
                {"hostname": "a", "status": "Success"},
                {"hostname": "a", "status": "Failed"},
            ],
            [{"hostname": "\ud800", "status": "Failed"}],
        ):
            with self.subTest(rows=rows):
                with patch.object(view, "_render_prepared_ansible_hosts", None):
                    reference = view.get_hosts_content(rows)
                self.assertEqual(view.get_hosts_content(rows), reference)

    def test_notice_keeps_wide_identifier_and_empty_host_section(self) -> None:
        data: dict[str, int | str] = {
            "id": 2**100,
            "name": "کار",
            "friendly_name": "Job",
            "url": "https://example.com/job",
            "status": "failed",
            "hosts_final_data": "",
        }
        for is_job in (False, True):
            with self.subTest(is_job=is_job):
                with patch.object(view, "_render_prepared_ansible_tower", None):
                    reference = view._render_notice(data, is_job)
                self.assertEqual(view._render_notice(data, is_job), reference)

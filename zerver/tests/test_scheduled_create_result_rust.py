from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.lib import scheduled_messages


class ScheduledCreateResultRustTest(SimpleTestCase):
    def test_creation_response_keeps_exact_kind_and_id(self) -> None:
        native = scheduled_messages._build_prepared_scheduled_create_result
        if native is None:
            self.skipTest("Native scheduled creation response is unavailable")

        for reminder, key in ((False, "scheduled_message_id"), (True, "reminder_id")):
            for job_id in (3, 2**63 - 1, 2**85):
                with (
                    self.subTest(reminder=reminder, job_id=job_id),
                    patch.object(
                        scheduled_messages, "_build_prepared_scheduled_create_result", wraps=native
                    ) as build,
                ):
                    response = scheduled_messages.scheduled_create_result(job_id, reminder=reminder)
                    self.assertEqual(response, {key: job_id})
                    self.assertIs(response[key], job_id)
                    build.assert_called_once_with(job_id, reminder)

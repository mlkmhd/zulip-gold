from unittest.mock import Mock, patch

from django.test import SimpleTestCase

from zerver.actions import scheduled_messages as scheduled_actions
from zerver.lib import scheduled_messages
from zerver.lib.message import SendMessageRequest
from zerver.models import ScheduledMessage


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

    def test_batch_preserves_duplicate_ids_and_input_order(self) -> None:
        native = scheduled_actions._collect_prepared_scheduled_ids
        if native is None:
            self.skipTest("Native scheduled ID collection is unavailable")
        request = Mock(spec=SendMessageRequest)
        jobs = [
            (ScheduledMessage(id=2**85), request),
            (ScheduledMessage(id=3), request),
            (ScheduledMessage(id=2**85), request),
        ]
        with patch.object(
            scheduled_actions, "_collect_prepared_scheduled_ids", wraps=native
        ) as collect:
            self.assertEqual(scheduled_actions._scheduled_ids(jobs), [2**85, 3, 2**85])
            self.assertEqual(scheduled_actions._scheduled_ids([]), [])
        self.assertEqual(collect.call_count, 2)

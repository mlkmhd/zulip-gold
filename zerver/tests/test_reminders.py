import datetime
import time
from collections.abc import Sequence
from typing import TYPE_CHECKING
from unittest import mock

import orjson
import time_machine
from django.db import connection
from django.test.utils import CaptureQueriesContext
from typing_extensions import override

from zerver.actions.realm_settings import do_deactivate_realm
from zerver.actions.scheduled_messages import (
    SCHEDULED_MESSAGE_LATE_CUTOFF_MINUTES,
    try_deliver_one_scheduled_message,
)
from zerver.actions.streams import do_change_stream_group_based_setting
from zerver.actions.users import change_user_is_active
from zerver.lib import scheduled_messages
from zerver.lib.events import fetch_initial_state_data
from zerver.lib.message import get_user_mentions_for_display
from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.test_helpers import most_recent_message
from zerver.lib.timestamp import timestamp_to_datetime
from zerver.lib.types import UserGroupMembersData
from zerver.models import Message, NamedUserGroup, ScheduledMessage, UserMessage
from zerver.models.recipients import Recipient, get_or_create_direct_message_group
from zerver.models.streams import get_stream
from zerver.models.users import UserProfile

if TYPE_CHECKING:
    from django.test.client import _MonkeyPatchedWSGIResponse as TestHttpResponse


class RemindersTest(ZulipTestCase):
    @override
    def setUp(self) -> None:
        super().setUp()
        # populate_db schedules messages for a year after the test
        # database was built, which may already be due.
        ScheduledMessage.objects.all().delete()

    def do_schedule_reminder(
        self,
        message_id: int,
        scheduled_delivery_timestamp: int,
        note: str | None = None,
    ) -> "TestHttpResponse":
        self.login("hamlet")

        payload: dict[str, int | str] = {
            "message_id": message_id,
            "scheduled_delivery_timestamp": scheduled_delivery_timestamp,
        }
        if note is not None:
            payload["note"] = note

        result = self.client_post("/json/reminders", payload)
        return result

    def create_reminder(self, content: str, message_type: str = "direct") -> ScheduledMessage:
        if message_type == "stream":
            message_id = self.send_channel_message_for_hamlet(content)
        else:
            message_id = self.send_dm_from_hamlet_to_othello(content)

        scheduled_delivery_timestamp = int(time.time() + 86400)
        result = self.do_schedule_reminder(message_id, scheduled_delivery_timestamp)
        self.assert_json_success(result)
        return self.last_scheduled_reminder()

    def last_scheduled_reminder(self) -> ScheduledMessage:
        return ScheduledMessage.objects.filter(delivery_type=ScheduledMessage.REMIND).order_by(
            "-id"
        )[0]

    def send_channel_message_for_hamlet(self, content: str) -> int:
        return self.send_stream_message(self.example_user("hamlet"), "Verona", content)

    def send_dm_from_hamlet_to_othello(self, content: str) -> int:
        return self.send_personal_message(
            self.example_user("hamlet"), self.example_user("othello"), content
        )

    def expected_hamlet_othello_ids(self) -> str:
        hamlet = self.example_user("hamlet")
        othello = self.example_user("othello")
        return ",".join(str(pk) for pk in sorted((hamlet.id, othello.id)))

    def fixture_verona_id(self) -> int:
        return get_stream("Verona", self.example_user("hamlet").realm).id

    def get_dm_reminder_content(
        self, msg_content: str, msg_id: int, dm_recipients: Sequence[UserProfile]
    ) -> str:
        recipient_mentions = get_user_mentions_for_display(list(dm_recipients))
        return (
            "You requested a reminder for the following direct message.\n\n"
            f"@_**King Hamlet|{self.example_user('hamlet').id}** [said](http://zulip.testserver/#narrow/dm/{self.expected_hamlet_othello_ids()}/near/{msg_id}) to {recipient_mentions}:\n```quote\n{msg_content}\n```"
        )

    def get_channel_message_reminder_content(self, msg_content: str, msg_id: int) -> str:
        return (
            f"You requested a reminder for the following message.\n\n"
            f"@_**King Hamlet|{self.example_user('hamlet').id}** [said](http://zulip.testserver/#narrow/channel/{self.fixture_verona_id()}-Verona/topic/test/near/{msg_id}) in [#Verona > test](#narrow/channel/{self.fixture_verona_id()}-Verona/topic/test/with/{msg_id}):\n```quote\n{msg_content}\n```"
        )

    def test_schedule_reminder(self) -> None:
        hamlet = self.example_user("hamlet")
        othello = self.example_user("othello")

        self.login("hamlet")
        content = "Test message"
        scheduled_delivery_timestamp = int(time.time() + 86400)

        # Create a direct message group for hamlet's self messages.
        hamlet_self_direct_message_group = get_or_create_direct_message_group(id_list=[hamlet.id])

        # Scheduling a reminder to a channel you are subscribed is successful.
        message_id = self.send_channel_message_for_hamlet(content)
        result = self.do_schedule_reminder(message_id, scheduled_delivery_timestamp)
        self.assert_json_success(result)
        scheduled_message = self.last_scheduled_reminder()
        self.assertEqual(
            scheduled_message.content,
            self.get_channel_message_reminder_content(content, message_id),
        )
        self.assertEqual(scheduled_message.recipient.type, Recipient.DIRECT_MESSAGE_GROUP)
        self.assertEqual(scheduled_message.recipient.type_id, hamlet_self_direct_message_group.id)
        self.assertEqual(scheduled_message.sender, hamlet)
        self.assertEqual(
            scheduled_message.scheduled_timestamp,
            timestamp_to_datetime(scheduled_delivery_timestamp),
        )
        self.assertEqual(
            scheduled_message.reminder_target_message_id,
            message_id,
        )
        self.assertEqual(scheduled_message.topic_name(), Message.DM_TOPIC)

        # Create a direct message group between hamlet and othello.
        get_or_create_direct_message_group(id_list=[hamlet.id, othello.id])

        # Scheduling a direct message with user IDs is successful.
        message_id = self.send_dm_from_hamlet_to_othello(content)
        result = self.do_schedule_reminder(message_id, scheduled_delivery_timestamp)
        self.assert_json_success(result)
        scheduled_message = self.last_scheduled_reminder()
        self.assertEqual(
            scheduled_message.content, self.get_dm_reminder_content(content, message_id, [othello])
        )
        self.assertEqual(scheduled_message.recipient.type, Recipient.DIRECT_MESSAGE_GROUP)
        self.assertEqual(scheduled_message.recipient.type_id, hamlet_self_direct_message_group.id)
        self.assertEqual(scheduled_message.sender, hamlet)
        self.assertEqual(
            scheduled_message.scheduled_timestamp,
            timestamp_to_datetime(scheduled_delivery_timestamp),
        )
        self.assertEqual(
            scheduled_message.reminder_target_message_id,
            message_id,
        )
        self.assertEqual(scheduled_message.topic_name(), Message.DM_TOPIC)

    def test_read_reminders_matches_initial_state_and_reference(self) -> None:
        user = self.example_user("hamlet")
        other_user = self.example_user("othello")
        native = scheduled_messages._render_projected_reminder_rows
        self.assertEqual(scheduled_messages.get_undelivered_reminders(user), [])
        last = self.create_reminder("later")
        first = self.create_reminder("زودتر")
        done = self.create_reminder("already delivered")
        other = self.create_reminder("another owner")
        first.scheduled_timestamp = last.scheduled_timestamp - datetime.timedelta(hours=1)
        first.failed = True
        first.save(update_fields=["scheduled_timestamp", "failed"])
        done.delivered = True
        done.save(update_fields=["delivered"])
        other.sender = other_user
        other.save(update_fields=["sender"])

        # Keep cache warm before comparing only the two list queries.
        scheduled_messages.get_undelivered_reminders(user)
        with (
            mock.patch.object(scheduled_messages, "_render_projected_reminder_rows", None),
            CaptureQueriesContext(connection) as old_queries,
        ):
            expected = scheduled_messages.get_undelivered_reminders(user)
        with CaptureQueriesContext(connection) as new_queries:
            actual = scheduled_messages.get_undelivered_reminders(user)
        self.assertEqual(orjson.dumps(actual), orjson.dumps(expected))
        self.assertEqual([row["reminder_id"] for row in actual], [first.id, last.id])
        self.assertEqual([row["failed"] for row in actual], [True, False])
        self.assertEqual([row["to"] for row in actual], [[user.id], [user.id]])
        if callable(native):
            self.assertLessEqual(len(new_queries), len(old_queries) - 4)

        response = self.api_get(user, "/api/v1/reminders")
        self.assert_json_success(response)
        self.assertEqual(response.json()["reminders"], expected)
        initial = fetch_initial_state_data(user, realm=user.realm, event_types=["reminders"])
        self.assertEqual(initial["reminders"], expected)

    def test_schedule_reminder_with_bad_timestamp(self) -> None:
        self.login("hamlet")
        content = "Test message"
        scheduled_delivery_timestamp = int(time.time() - 86400)

        message_id = self.send_channel_message_for_hamlet(content)
        result = self.do_schedule_reminder(message_id, scheduled_delivery_timestamp)
        self.assert_json_error(result, "Scheduled delivery time must be in the future.")

    def test_schedule_reminder_with_bad_message_id(self) -> None:
        self.login("hamlet")
        scheduled_delivery_timestamp = int(time.time() + 86400)

        result = self.do_schedule_reminder(123456789, scheduled_delivery_timestamp)
        self.assert_json_error(result, "Invalid message(s)")

    def test_reminder_target_access_checks_receipt_and_current_channel_access(self) -> None:
        owner = self.example_user("hamlet")
        other = self.example_user("othello")
        admin = self.example_user("iago")
        old_dm_id = self.send_personal_message(other, admin)
        timestamp = int(time.time()) + 86400
        self.assert_json_error(
            self.do_schedule_reminder(old_dm_id, timestamp), "Invalid message(s)"
        )

        private_history = self.make_stream(
            "Private reminder history", invite_only=True, history_public_to_subscribers=False
        )
        self.subscribe(other, private_history.name)
        old_id = self.send_stream_message(other, private_history.name)
        self.subscribe(owner, private_history.name)
        self.assert_json_error(self.do_schedule_reminder(old_id, timestamp), "Invalid message(s)")

        current_id = self.send_stream_message(other, private_history.name, "Original content")
        self.assert_json_success(self.do_schedule_reminder(current_id, timestamp))
        reminder = self.last_scheduled_reminder()
        self.assertIn("Original content", reminder.content)
        self.unsubscribe(owner, private_history.name)
        self.assertTrue(
            UserMessage.objects.filter(user_profile=owner, message_id=current_id).exists()
        )
        self.assert_json_error(
            self.do_schedule_reminder(current_id, timestamp), "Invalid message(s)"
        )

        Message.objects.filter(id=current_id).update(content="Content edited after access was lost")
        with (
            time_machine.travel(reminder.scheduled_timestamp, tick=False),
            self.assertLogs(level="INFO") as logs,
        ):
            self.assertTrue(try_deliver_one_scheduled_message())
        self.assertEqual(
            logs.output,
            [
                f"INFO:root:Sending scheduled message {reminder.id} with date {reminder.scheduled_timestamp} (sender: {reminder.sender_id})"
            ],
        )
        reminder.refresh_from_db()
        self.assertTrue(reminder.delivered)
        assert reminder.delivered_message_id is not None
        self.assertEqual(
            Message.objects.get(id=reminder.delivered_message_id).content, reminder.content
        )

        subscriber_history = self.make_stream(
            "Shared reminder history", invite_only=True, history_public_to_subscribers=True
        )
        self.subscribe(other, subscriber_history.name)
        shared_id = self.send_stream_message(other, subscriber_history.name)
        self.assert_json_error(
            self.do_schedule_reminder(shared_id, timestamp), "Invalid message(s)"
        )
        members = NamedUserGroup.objects.get(name="hamletcharacters", realm=owner.realm)
        do_change_stream_group_based_setting(
            subscriber_history,
            "can_subscribe_group",
            UserGroupMembersData(direct_members=[], direct_subgroups=[members.id]),
            acting_user=admin,
        )
        self.assertFalse(
            UserMessage.objects.filter(user_profile=owner, message_id=shared_id).exists()
        )
        self.assert_json_success(self.do_schedule_reminder(shared_id, timestamp))

    def test_successful_deliver_direct_message_reminder(self) -> None:
        # No scheduled message
        result = try_deliver_one_scheduled_message()
        self.assertFalse(result)

        content = "Test content"
        reminder = self.create_reminder(content)

        # mock current time to be greater than the scheduled time, so that the `scheduled_message` can be sent.
        more_than_scheduled_delivery_datetime = reminder.scheduled_timestamp + datetime.timedelta(
            minutes=1
        )

        with (
            time_machine.travel(more_than_scheduled_delivery_datetime, tick=False),
            self.assertLogs(level="INFO") as logs,
        ):
            result = try_deliver_one_scheduled_message()
            self.assertTrue(result)
            reminder.refresh_from_db()
            self.assertEqual(
                logs.output,
                [
                    f"INFO:root:Sending scheduled message {reminder.id} with date {reminder.scheduled_timestamp} (sender: {reminder.sender_id})"
                ],
            )
            self.assertEqual(reminder.delivered, True)
            self.assertEqual(reminder.failed, False)
            assert isinstance(reminder.delivered_message_id, int)
            delivered_message = Message.objects.get(id=reminder.delivered_message_id)
            assert isinstance(reminder.reminder_target_message_id, int)
            self.assertEqual(
                delivered_message.content,
                self.get_dm_reminder_content(
                    content, reminder.reminder_target_message_id, [self.example_user("othello")]
                ),
            )
            self.assertEqual(delivered_message.date_sent, more_than_scheduled_delivery_datetime)

    def test_successful_deliver_channel_message_reminder(self) -> None:
        # No scheduled message
        result = try_deliver_one_scheduled_message()
        self.assertFalse(result)

        content = "Test content"
        reminder = self.create_reminder(content, "stream")

        # mock current time to be greater than the scheduled time, so that the `scheduled_message` can be sent.
        more_than_scheduled_delivery_datetime = reminder.scheduled_timestamp + datetime.timedelta(
            minutes=1
        )

        with (
            time_machine.travel(more_than_scheduled_delivery_datetime, tick=False),
            self.assertLogs(level="INFO") as logs,
        ):
            result = try_deliver_one_scheduled_message()
            self.assertTrue(result)
            reminder.refresh_from_db()
            self.assertEqual(
                logs.output,
                [
                    f"INFO:root:Sending scheduled message {reminder.id} with date {reminder.scheduled_timestamp} (sender: {reminder.sender_id})"
                ],
            )
            self.assertEqual(reminder.delivered, True)
            self.assertEqual(reminder.failed, False)
            assert isinstance(reminder.delivered_message_id, int)
            delivered_message = Message.objects.get(id=reminder.delivered_message_id)
            assert isinstance(reminder.reminder_target_message_id, int)
            self.assertEqual(
                delivered_message.content,
                self.get_channel_message_reminder_content(
                    content, reminder.reminder_target_message_id
                ),
            )
            self.assertEqual(delivered_message.date_sent, more_than_scheduled_delivery_datetime)

    def test_send_reminder_at_max_content_limit(self) -> None:
        # No scheduled message
        result = try_deliver_one_scheduled_message()
        self.assertFalse(result)

        content = "سلام📝" * 4 + "x" * 9980
        reminder = self.create_reminder(content)

        # mock current time to be greater than the scheduled time, so that the `scheduled_message` can be sent.
        more_than_scheduled_delivery_datetime = reminder.scheduled_timestamp + datetime.timedelta(
            minutes=1
        )

        with (
            time_machine.travel(more_than_scheduled_delivery_datetime, tick=False),
            self.assertLogs(level="INFO") as logs,
        ):
            result = try_deliver_one_scheduled_message()
            self.assertTrue(result)
            reminder.refresh_from_db()
            self.assertEqual(
                logs.output,
                [
                    f"INFO:root:Sending scheduled message {reminder.id} with date {reminder.scheduled_timestamp} (sender: {reminder.sender_id})"
                ],
            )
            self.assertEqual(reminder.delivered, True)
            self.assertEqual(reminder.failed, False)
            assert isinstance(reminder.delivered_message_id, int)
            delivered_message = Message.objects.get(id=reminder.delivered_message_id)
            # The reminder message is truncated to 10,000 characters if it exceeds the limit.
            assert isinstance(reminder.reminder_target_message_id, int)
            othello = self.example_user("othello")
            length_of_reminder_content_wrapper = len(
                self.get_dm_reminder_content(
                    "\n[message truncated]",
                    reminder.reminder_target_message_id,
                    [othello],
                )
            )
            self.assertEqual(
                delivered_message.content,
                self.get_dm_reminder_content(
                    content[:-length_of_reminder_content_wrapper] + "\n[message truncated]",
                    reminder.reminder_target_message_id,
                    [othello],
                ),
            )
            self.assertEqual(delivered_message.date_sent, more_than_scheduled_delivery_datetime)

    def test_scheduled_reminder_with_inaccessible_message(self) -> None:
        # No scheduled message
        result = try_deliver_one_scheduled_message()
        self.assertFalse(result)

        content = "Test content"
        reminder = self.create_reminder(content)

        # Delete the message to make it inaccessible.
        assert isinstance(reminder.reminder_target_message_id, int)
        Message.objects.filter(id=reminder.reminder_target_message_id).delete()

        # mock current time to be greater than the scheduled time, so that the `scheduled_message` can be sent.
        more_than_scheduled_delivery_datetime = reminder.scheduled_timestamp + datetime.timedelta(
            minutes=1
        )
        with (
            time_machine.travel(more_than_scheduled_delivery_datetime, tick=False),
            self.assertLogs(level="INFO") as logs,
        ):
            result = try_deliver_one_scheduled_message()
            self.assertTrue(result)
            reminder.refresh_from_db()
            self.assertEqual(
                logs.output,
                [
                    f"INFO:root:Sending scheduled message {reminder.id} with date {reminder.scheduled_timestamp} (sender: {reminder.sender_id})"
                ],
            )
            self.assertEqual(reminder.delivered, True)
            self.assertEqual(reminder.failed, False)
            assert isinstance(reminder.delivered_message_id, int)
            delivered_message = Message.objects.get(id=reminder.delivered_message_id)
            self.assertEqual(
                delivered_message.content,
                self.get_dm_reminder_content(
                    content, reminder.reminder_target_message_id, [self.example_user("othello")]
                ),
            )
            self.assertEqual(delivered_message.date_sent, more_than_scheduled_delivery_datetime)

    def test_reminder_still_fires_past_late_cutoff(self) -> None:
        # Reminders deliberately bypass the late-cutoff guard: a
        # reminder delivered late is strictly more useful to the
        # sender than one silently dropped.
        content = "Test content"
        reminder = self.create_reminder(content)

        too_late_datetime = reminder.scheduled_timestamp + datetime.timedelta(
            minutes=SCHEDULED_MESSAGE_LATE_CUTOFF_MINUTES + 1
        )
        with (
            time_machine.travel(too_late_datetime, tick=False),
            self.assertLogs(level="INFO") as logs,
        ):
            self.assertTrue(try_deliver_one_scheduled_message())

        reminder.refresh_from_db()
        self.assertTrue(reminder.delivered)
        self.assertFalse(reminder.failed)
        assert isinstance(reminder.delivered_message_id, int)
        self.assertEqual(
            logs.output,
            [
                f"INFO:root:Sending scheduled message {reminder.id} with date {reminder.scheduled_timestamp} (sender: {reminder.sender_id})"
            ],
        )
        delivered_message = Message.objects.get(id=reminder.delivered_message_id)
        assert isinstance(reminder.reminder_target_message_id, int)
        self.assertEqual(
            delivered_message.content,
            self.get_dm_reminder_content(
                content, reminder.reminder_target_message_id, [self.example_user("othello")]
            ),
        )
        self.assertEqual(delivered_message.date_sent, too_late_datetime)

    def assert_reminder_dropped_silently(
        self,
        reminder: ScheduledMessage,
        expected_failure_message: str,
        message_before: Message,
        logs_output: list[str],
    ) -> None:
        # Reminders have their own notification system, so a failed
        # reminder is expected to be recorded on the row but NOT to
        # send a failure DM back to the sender.
        reminder.refresh_from_db()
        self.assertTrue(reminder.failed)
        self.assertFalse(reminder.delivered)
        self.assertIsNone(reminder.delivered_message_id)
        self.assertEqual(reminder.failure_message, expected_failure_message)
        self.assertEqual(
            logs_output,
            [
                f"INFO:root:Sending scheduled message {reminder.id} with date {reminder.scheduled_timestamp} (sender: {reminder.sender_id})",
                f"INFO:root:Failed with message: {expected_failure_message}",
            ],
        )
        self.assertEqual(most_recent_message(reminder.sender).id, message_before.id)

    def test_reminder_refused_for_deactivated_sender(self) -> None:
        expected_failure_message = "Account is deactivated"
        reminder = self.create_reminder("Test content")
        message_before = most_recent_message(reminder.sender)

        with (
            time_machine.travel(
                reminder.scheduled_timestamp + datetime.timedelta(minutes=1), tick=False
            ),
            self.assertLogs(level="INFO") as logs,
        ):
            change_user_is_active(reminder.sender, False)
            self.assertTrue(try_deliver_one_scheduled_message())

        self.assert_reminder_dropped_silently(
            reminder, expected_failure_message, message_before, logs.output
        )

    def test_reminder_refused_when_send_returns_none(self) -> None:
        # internal_send_private_message swallows JsonableError from
        # check_message and returns None; the worker must still mark
        # the row failed rather than delivered with a NULL message id.
        expected_failure_message = "Reminder could not be sent."
        reminder = self.create_reminder("Test content")
        message_before = most_recent_message(reminder.sender)

        with (
            time_machine.travel(
                reminder.scheduled_timestamp + datetime.timedelta(minutes=1), tick=False
            ),
            mock.patch(
                "zerver.actions.scheduled_messages.internal_send_private_message",
                return_value=None,
            ),
            self.assertLogs(level="INFO") as logs,
        ):
            self.assertTrue(try_deliver_one_scheduled_message())

        self.assert_reminder_dropped_silently(
            reminder, expected_failure_message, message_before, logs.output
        )

    def test_reminder_refused_for_deactivated_realm(self) -> None:
        expected_failure_message = "This organization has been deactivated"
        reminder = self.create_reminder("Test content")
        message_before = most_recent_message(reminder.sender)

        with (
            time_machine.travel(
                reminder.scheduled_timestamp + datetime.timedelta(minutes=1), tick=False
            ),
            self.assertLogs(level="INFO") as logs,
        ):
            do_deactivate_realm(
                reminder.realm,
                acting_user=None,
                deactivation_reason="owner_request",
                email_owners=False,
            )
            self.assertTrue(try_deliver_one_scheduled_message())

        self.assert_reminder_dropped_silently(
            reminder, expected_failure_message, message_before, logs.output
        )

    def test_delete_reminder(self) -> None:
        hamlet = self.example_user("hamlet")
        cordelia = self.example_user("cordelia")

        response = self.api_get(hamlet, "/api/v1/reminders")
        self.assert_json_success(response)
        response_data = response.json()
        self.assertEqual(response_data["reminders"], [])

        # Create a test message to schedule a reminder for.
        message_id = self.send_stream_message(
            hamlet,
            "Denmark",
        )

        # Schedule a reminder for the created message.
        deliver_at = int(time.time() + 86400)

        response = self.do_schedule_reminder(
            message_id=message_id,
            scheduled_delivery_timestamp=deliver_at,
        )
        self.assert_json_success(response)
        response_data = response.json()
        self.assertIn("reminder_id", response_data)
        reminder_id = response_data["reminder_id"]

        # Verify that the reminder was scheduled correctly.
        reminders_response = self.api_get(hamlet, "/api/v1/reminders")
        self.assert_json_success(reminders_response)
        reminders_data = reminders_response.json()
        self.assert_length(reminders_data["reminders"], 1)
        reminder = reminders_data["reminders"][0]
        self.assertEqual(reminder["reminder_id"], reminder_id)
        self.assertEqual(reminder["reminder_target_message_id"], message_id)

        # Test deleting the reminder with the wrong user.
        result = self.api_delete(cordelia, f"/api/v1/reminders/{reminder_id}")
        self.assert_json_error(result, "Reminder does not exist", status_code=404)

        # Test deleting the reminder.
        result = self.client_delete(f"/json/reminders/{reminder_id}")
        self.assert_json_success(result)

        # Verify that the reminder was deleted.
        self.assertEqual(response.status_code, 200)
        reminders_response = self.api_get(hamlet, "/api/v1/reminders")
        self.assert_json_success(reminders_response)
        reminders_data = reminders_response.json()
        self.assert_length(reminders_data["reminders"], 0)

        # Try deleting again to trigger failure.
        result = self.client_delete(f"/json/reminders/{reminder_id}")
        self.assert_json_error(result, "Reminder does not exist", status_code=404)

    def test_reminder_for_poll(self) -> None:
        content = "/poll What is your favorite color?"
        reminder = self.create_reminder(content)

        # mock current time to be greater than the scheduled time, so that the `scheduled_message` can be sent.
        more_than_scheduled_delivery_datetime = reminder.scheduled_timestamp + datetime.timedelta(
            minutes=1
        )

        with (
            time_machine.travel(more_than_scheduled_delivery_datetime, tick=False),
            self.assertLogs(level="INFO") as logs,
        ):
            result = try_deliver_one_scheduled_message()
            self.assertTrue(result)
            reminder.refresh_from_db()
            self.assertEqual(
                logs.output,
                [
                    f"INFO:root:Sending scheduled message {reminder.id} with date {reminder.scheduled_timestamp} (sender: {reminder.sender_id})"
                ],
            )
            self.assertEqual(reminder.delivered, True)
            self.assertEqual(reminder.failed, False)
            assert isinstance(reminder.delivered_message_id, int)
            delivered_message = Message.objects.get(id=reminder.delivered_message_id)
            assert isinstance(reminder.reminder_target_message_id, int)
            recipient_mentions = get_user_mentions_for_display([self.example_user("othello")])
            self.assertEqual(
                delivered_message.content,
                "You requested a reminder for the following direct message."
                "\n\n"
                f"@_**King Hamlet|{self.example_user('hamlet').id}** [sent](http://zulip.testserver/#narrow/dm/{self.expected_hamlet_othello_ids()}/near/{reminder.reminder_target_message_id}) a poll to {recipient_mentions}.",
            )
            self.assertEqual(delivered_message.date_sent, more_than_scheduled_delivery_datetime)

    def test_reminder_for_todo(self) -> None:
        content = "/todo List of tasks"
        reminder = self.create_reminder(content)

        # mock current time to be greater than the scheduled time, so that the `scheduled_message` can be sent.
        more_than_scheduled_delivery_datetime = reminder.scheduled_timestamp + datetime.timedelta(
            minutes=1
        )

        with (
            time_machine.travel(more_than_scheduled_delivery_datetime, tick=False),
            self.assertLogs(level="INFO") as logs,
        ):
            result = try_deliver_one_scheduled_message()
            self.assertTrue(result)
            reminder.refresh_from_db()
            self.assertEqual(
                logs.output,
                [
                    f"INFO:root:Sending scheduled message {reminder.id} with date {reminder.scheduled_timestamp} (sender: {reminder.sender_id})"
                ],
            )
            self.assertEqual(reminder.delivered, True)
            self.assertEqual(reminder.failed, False)
            assert isinstance(reminder.delivered_message_id, int)
            delivered_message = Message.objects.get(id=reminder.delivered_message_id)
            assert isinstance(reminder.reminder_target_message_id, int)
            recipient_mentions = get_user_mentions_for_display([self.example_user("othello")])
            self.assertEqual(
                delivered_message.content,
                "You requested a reminder for the following direct message."
                "\n\n"
                f"@_**King Hamlet|{self.example_user('hamlet').id}** [sent](http://zulip.testserver/#narrow/dm/{self.expected_hamlet_othello_ids()}/near/{reminder.reminder_target_message_id}) a todo list to {recipient_mentions}.",
            )
            self.assertEqual(delivered_message.date_sent, more_than_scheduled_delivery_datetime)

    def test_notes_in_reminder(self) -> None:
        content = "Test message with notes"
        note = "This is a note for the reminder."
        scheduled_delivery_timestamp = int(time.time() + 86400)
        recipient_mentions = get_user_mentions_for_display([self.example_user("othello")])

        message_id = self.send_channel_message_for_hamlet(content)
        result = self.do_schedule_reminder(message_id, scheduled_delivery_timestamp, note)
        self.assert_json_success(result)
        scheduled_message = self.last_scheduled_reminder()
        self.assertEqual(scheduled_message.reminder_note, note)
        self.assertEqual(
            scheduled_message.content,
            f"You requested a reminder for the following message. Note:\n > {note}\n\n"
            f"@_**King Hamlet|{self.example_user('hamlet').id}** [said](http://zulip.testserver/#narrow/channel/{self.fixture_verona_id()}-Verona/topic/test/near/{message_id}) in [#Verona > test](#narrow/channel/{self.fixture_verona_id()}-Verona/topic/test/with/{message_id}):\n```quote\n{content}\n```",
        )

        message_id = self.send_dm_from_hamlet_to_othello(content)
        result = self.do_schedule_reminder(message_id, scheduled_delivery_timestamp, note)
        self.assert_json_success(result)
        scheduled_message = self.last_scheduled_reminder()
        self.assertEqual(
            scheduled_message.content,
            f"You requested a reminder for the following direct message. Note:\n > {note}\n\n"
            f"@_**King Hamlet|{self.example_user('hamlet').id}** [said](http://zulip.testserver/#narrow/dm/{self.expected_hamlet_othello_ids()}/near/{message_id}) to {recipient_mentions}:\n```quote\n{content}\n```",
        )

        # Test with no note
        message_id = self.send_dm_from_hamlet_to_othello(content)
        result = self.do_schedule_reminder(message_id, scheduled_delivery_timestamp)
        self.assert_json_success(result)
        scheduled_message = self.last_scheduled_reminder()
        self.assertEqual(scheduled_message.reminder_note, "")
        self.assertEqual(
            scheduled_message.content,
            self.get_dm_reminder_content(content, message_id, [self.example_user("othello")]),
        )

        # Test with note exceeding maximum length
        note = "long note"
        with self.settings(MAX_REMINDER_NOTE_LENGTH=len(note) - 1):
            result = self.do_schedule_reminder(message_id, scheduled_delivery_timestamp, note)
            self.assert_json_error(
                result,
                f"Maximum reminder note length: {len(note) - 1} characters",
                status_code=400,
            )

        # Test with note containing formatting characters
        note = "{123}"
        content = "{456}"
        message_id = self.send_stream_message(
            self.example_user("hamlet"), "Verona", content, topic_name="{789}"
        )
        result = self.do_schedule_reminder(message_id, scheduled_delivery_timestamp, note)
        self.assert_json_success(result)
        scheduled_message = self.last_scheduled_reminder()
        self.assertEqual(
            scheduled_message.content,
            "You requested a reminder for the following message. Note:\n > {123}\n\n"
            f"@_**King Hamlet|{self.example_user('hamlet').id}** [said](http://zulip.testserver/#narrow/channel/{self.fixture_verona_id()}-Verona/topic/.7B789.7D/near/{message_id})"
            f" in [#Verona > {{789}}](#narrow/channel/{self.fixture_verona_id()}-Verona/topic/.7B789.7D/with/"
            f"{message_id}):\n"
            f"```quote\n{content}\n```",
        )

    def test_reminder_note_unicode_length_and_whitespace(self) -> None:
        content = "A message to remember"
        message_id = self.send_dm_from_hamlet_to_othello(content)
        timestamp = int(time.time() + 86400)
        raw_note = "\n\n📝ش\u3000\u001f"
        with self.settings(MAX_REMINDER_NOTE_LENGTH=1):
            self.assert_json_error(
                self.do_schedule_reminder(message_id, timestamp, raw_note),
                "Maximum reminder note length: 1 characters",
            )
        with self.settings(MAX_REMINDER_NOTE_LENGTH=2):
            self.assert_json_success(self.do_schedule_reminder(message_id, timestamp, raw_note))
        reminder = self.last_scheduled_reminder()
        self.assertEqual(reminder.reminder_note, raw_note)
        self.assertIn("Note:\n > 📝ش\n\n", reminder.content)

    def test_reminder_channel_link_escapes_topic_punctuation(self) -> None:
        message_id = self.send_stream_message(
            self.example_user("hamlet"), "Verona", "Remember this", topic_name="[x] & $$$ > `*"
        )
        self.assert_json_success(self.do_schedule_reminder(message_id, int(time.time()) + 86400))
        reminder = self.last_scheduled_reminder()
        self.assertIn(
            "[#Verona > &#91;x&#93; &amp; &#36;&#36;$ &gt; &#96;&#42;]"
            f"(#narrow/channel/{self.fixture_verona_id()}-Verona/topic/.5Bx.5D.20.26.20.24.24.24.20.3E.20.60.2A/with/{message_id})",
            reminder.content,
        )

    def test_reminder_group_message_lists_recipients_in_display_order(self) -> None:
        sender = self.example_user("hamlet")
        iago = self.example_user("iago")
        othello = self.example_user("othello")
        zoe = self.example_user("ZOE")
        message_id = self.send_group_direct_message(sender, [zoe, othello, iago], "Remember this")
        self.assert_json_success(self.do_schedule_reminder(message_id, int(time.time()) + 86400))
        reminder = self.last_scheduled_reminder()
        self.assertIn(
            f" to @_**{iago.full_name}|{iago.id}**, @_**{othello.full_name}|{othello.id}**,"
            f" and @_**{zoe.full_name}|{zoe.id}**:\n",
            reminder.content,
        )

    def test_reminder_for_message_with_code_block(self) -> None:
        content = "Look at this:\n```\nprint('hello')\n```\nDoes it work?"
        message_id = self.send_channel_message_for_hamlet(content)
        result = self.do_schedule_reminder(message_id, int(time.time() + 86400))
        self.assert_json_success(result)
        scheduled_message = self.last_scheduled_reminder()

        self.assertEqual(
            scheduled_message.content,
            f"""
You requested a reminder for the following message.

@_**King Hamlet|{self.example_user("hamlet").id}** [said](http://zulip.testserver/#narrow/channel/{self.fixture_verona_id()}-Verona/topic/test/near/{message_id}) in [#Verona > test](#narrow/channel/{self.fixture_verona_id()}-Verona/topic/test/with/{message_id}):
````quote
Look at this:
```
print('hello')
```
Does it work?
````
""".strip(),
        )
        self.assertIn(
            '<blockquote>\n<p>Look at this:</p>\n<div class="codehilite"',
            scheduled_message.rendered_content,
        )
        self.assertIn("<p>Does it work?</p>\n</blockquote>", scheduled_message.rendered_content)

    def test_schedule_reminder_ones_own_message(self) -> None:
        content = "Test message"
        scheduled_delivery_timestamp = int(time.time() + 86400)
        hamlet = self.example_user("hamlet")

        message_id = self.send_personal_message(hamlet, hamlet, content)
        result = self.do_schedule_reminder(message_id, scheduled_delivery_timestamp)
        self.assert_json_success(result)
        scheduled_message = self.last_scheduled_reminder()

        self.assertEqual(
            scheduled_message.content,
            (
                "You requested a reminder for the following direct message.\n\n"
                f"You [sent](http://zulip.testserver/#narrow/dm/{hamlet.id}/near/{message_id}) a note to yourself:\n```quote\n{content}\n```"
            ),
        )

        content = "/todo Test todo list"
        scheduled_delivery_timestamp = int(time.time() + 86400)
        hamlet = self.example_user("hamlet")

        message_id = self.send_personal_message(hamlet, hamlet, content)
        result = self.do_schedule_reminder(message_id, scheduled_delivery_timestamp)
        self.assert_json_success(result)
        scheduled_message = self.last_scheduled_reminder()

        self.assertEqual(
            scheduled_message.content,
            (
                "You requested a reminder for the following direct message.\n\n"
                f"You [sent](http://zulip.testserver/#narrow/dm/{hamlet.id}/near/{message_id}) yourself a todo list."
            ),
        )

        content = "/poll Test poll"
        scheduled_delivery_timestamp = int(time.time() + 86400)
        hamlet = self.example_user("hamlet")

        message_id = self.send_personal_message(hamlet, hamlet, content)
        result = self.do_schedule_reminder(message_id, scheduled_delivery_timestamp)
        self.assert_json_success(result)
        scheduled_message = self.last_scheduled_reminder()

        self.assertEqual(
            scheduled_message.content,
            (
                "You requested a reminder for the following direct message.\n\n"
                f"You [sent](http://zulip.testserver/#narrow/dm/{hamlet.id}/near/{message_id}) yourself a poll."
            ),
        )

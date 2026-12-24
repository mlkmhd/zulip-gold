import time
from collections import deque
from collections.abc import Callable, Collection, Mapping
from types import MappingProxyType
from typing import Any
from unittest import mock

import orjson
import time_machine
from django.http import HttpRequest, HttpResponse
from typing_extensions import override

from zerver.actions.message_send import internal_send_private_message
from zerver.actions.muted_users import do_mute_user
from zerver.actions.streams import do_change_subscription_property
from zerver.actions.user_groups import check_add_user_group
from zerver.actions.user_settings import do_change_user_setting
from zerver.actions.user_topics import do_set_user_topic_visibility_policy
from zerver.lib import native_event_queue, native_presence
from zerver.lib.cache import cache_delete, get_muting_users_cache_key
from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.test_helpers import HostRequestMock, dummy_handler, mock_queue_publish
from zerver.lib.topic import ORIG_TOPIC, TOPIC_NAME
from zerver.models import (
    Device,
    Draft,
    Message,
    RealmAuditLog,
    Recipient,
    SavedSnippet,
    Subscription,
    UserMessage,
    UserProfile,
    UserTopic,
)
from zerver.models.custom_profile_fields import CustomProfileField
from zerver.models.realm_audit_logs import AuditLogEventType
from zerver.models.streams import get_stream
from zerver.tornado.event_queue import (
    DEFAULT_EVENT_QUEUE_TIMEOUT_SECS,
    EVENT_QUEUE_OFFLINE_TIMEOUT_SECS,
    MAX_QUEUE_TIMEOUT_SECS,
    MOBILE_EVENT_QUEUE_TIMEOUT_SECS,
    ClientDescriptor,
    access_client_descriptor,
    add_client_gc_hook,
    allocate_client_descriptor,
    build_client_presence_events,
    build_client_realm_emoji_events,
    build_legacy_profile_fields_event,
    clients,
    clients_accepting_event,
    compute_full_event_type,
    gc_event_queues,
    get_client_info_for_message_event,
    mark_clients_offline,
    maybe_enqueue_notifications,
    missedmessage_hook,
    persistent_queue_filename,
    process_deletion_event,
    process_mark_message_unread_event,
    process_message_update_event,
    process_notification,
    process_stream_creation_event,
    process_stream_deletion_event,
    process_stream_typing_notification_event,
    process_user_group_creation_event,
    process_user_group_name_update_event,
    process_user_topic_event,
    receiver_is_off_zulip,
)
from zerver.tornado.views import cleanup_event_queue, get_events


class MaybeEnqueueNotificationsTest(ZulipTestCase):
    def test_maybe_enqueue_notifications(self) -> None:
        # We've already tested the "when to send notifications" logic as part of the
        # notification_data module.
        # This test is for verifying whether `maybe_enqueue_notifications` returns the
        # `already_notified` data correctly.
        params = self.get_maybe_enqueue_notifications_parameters(
            message_id=1, user_id=1, acting_user_id=2
        )

        with mock_queue_publish(
            "zerver.tornado.event_queue.queue_json_publish_rollback_unsafe"
        ) as mock_queue_json_publish:
            notified = maybe_enqueue_notifications(**params)
            mock_queue_json_publish.assert_not_called()

        with mock_queue_publish(
            "zerver.tornado.event_queue.queue_json_publish_rollback_unsafe"
        ) as mock_queue_json_publish:
            params["user_notifications_data"] = self.create_user_notifications_data_object(
                user_id=1, dm_push_notify=True, dm_email_notify=True
            )
            notified = maybe_enqueue_notifications(**params)
            self.assertTrue(mock_queue_json_publish.call_count, 2)

            queues_pushed = [entry[0][0] for entry in mock_queue_json_publish.call_args_list]
            self.assertIn("missedmessage_mobile_notifications", queues_pushed)
            self.assertIn("missedmessage_emails", queues_pushed)

            self.assertTrue(notified["email_notified"])
            self.assertTrue(notified["push_notified"])

        with mock_queue_publish(
            "zerver.tornado.event_queue.queue_json_publish_rollback_unsafe"
        ) as mock_queue_json_publish:
            params = self.get_maybe_enqueue_notifications_parameters(
                message_id=1,
                acting_user_id=2,
                user_id=3,
                mention_push_notify=True,
                mention_email_notify=True,
                mentioned_user_group_id=33,
            )
            notified = maybe_enqueue_notifications(**params)
            self.assertTrue(mock_queue_json_publish.call_count, 2)

            push_notice = mock_queue_json_publish.call_args_list[0][0][1]
            self.assertEqual(push_notice["mentioned_user_group_id"], 33)

            email_notice = mock_queue_json_publish.call_args_list[1][0][1]
            self.assertEqual(email_notice["mentioned_user_group_id"], 33)


class StreamWatchersTest(ZulipTestCase):
    def test_stream_watchers(self) -> None:
        """
        We used to have a bug with stream_watchers, where we set their flags to
        None.
        """
        cordelia = self.example_user("cordelia")
        hamlet = self.example_user("hamlet")
        realm = hamlet.realm
        stream_name = "Denmark"

        self.subscribe(cordelia, stream_name)
        self.unsubscribe(hamlet, stream_name)

        queue_data = dict(
            all_public_streams=True,
            apply_markdown=True,
            client_gravatar=True,
            client_type_name="home grown API program",
            event_types=["message"],
            last_connection_time=time.time(),
            queue_timeout=0,
            realm_id=realm.id,
            user_profile_id=hamlet.id,
        )

        client = allocate_client_descriptor(queue_data)

        self.send_stream_message(cordelia, stream_name)

        self.assert_length(client.event_queue.contents(), 1)

        # This next line of code should silently succeed and basically do
        # nothing under the covers.  This test is here to prevent a bug
        # from re-appearing.
        missedmessage_hook(
            user_profile_id=hamlet.id,
            client=client,
            last_client_for_user=True,
        )


class MissedMessageHookTest(ZulipTestCase):
    """Tests what arguments missedmessage_hook passes into maybe_enqueue_notifications.
    Combined with the previous test, this ensures that the missedmessage_hook is correct"""

    def tornado_call(
        self,
        view_func: Callable[[HttpRequest, UserProfile], HttpResponse],
        user_profile: UserProfile,
        post_data: dict[str, Any],
    ) -> HttpResponse:
        request = HostRequestMock(post_data, user_profile, tornado_handler=dummy_handler)
        return view_func(request, user_profile)

    def allocate_event_queue(self, user: UserProfile) -> ClientDescriptor:
        result = self.tornado_call(
            get_events,
            user,
            {
                "apply_markdown": orjson.dumps(True).decode(),
                "client_gravatar": orjson.dumps(True).decode(),
                "event_types": orjson.dumps(["message"]).decode(),
                "user_client": "website",
                "dont_block": orjson.dumps(True).decode(),
            },
        )
        self.assert_json_success(result)
        queue_id = orjson.loads(result.content)["queue_id"]
        return access_client_descriptor(user.id, queue_id)

    def destroy_event_queue(self, user: UserProfile, queue_id: str) -> None:
        # Ignore this when running mypy, since mypy expects queue_id to be specified when calling the function
        # but it is actually extracted from the request body using the typed_endpoint decorator.
        result = self.tornado_call(cleanup_event_queue, user, {"queue_id": queue_id})  # type: ignore[arg-type]
        self.assert_json_success(result)

    def assert_maybe_enqueue_notifications_call_args(
        self,
        args_dict: Collection[Any],
        message_id: int,
        user_id: int,
        **kwargs: Any,
    ) -> None:
        expected_args_dict = self.get_maybe_enqueue_notifications_parameters(
            user_id=user_id,
            acting_user_id=self.example_user("iago").id,
            message_id=message_id,
            **kwargs,
        )
        self.assertEqual(args_dict, expected_args_dict)

    def change_subscription_properties(self, properties: dict[str, bool]) -> None:
        stream = get_stream("Denmark", self.user_profile.realm)
        sub = Subscription.objects.get(
            user_profile=self.user_profile,
            recipient__type=Recipient.STREAM,
            recipient__type_id=stream.id,
        )
        for property_name, value in properties.items():
            do_change_subscription_property(
                self.user_profile, sub, stream, property_name, value, acting_user=None
            )

    @override
    def setUp(self) -> None:
        super().setUp()
        self.user_profile = self.example_user("hamlet")
        self.cordelia = self.example_user("cordelia")
        do_change_user_setting(
            self.user_profile, "enable_online_push_notifications", False, acting_user=None
        )
        self.register_push_device(self.user_profile.id)
        self.iago = self.example_user("iago")
        self.client_descriptor = self.allocate_event_queue(self.user_profile)
        self.assertTrue(self.client_descriptor.event_queue.empty())

        self.login_user(self.user_profile)

    @override
    def tearDown(self) -> None:
        self.destroy_event_queue(self.user_profile, self.client_descriptor.event_queue.id)
        super().tearDown()

    def test_basic(self) -> None:
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            # To test the missed_message hook, we first need to send a message
            msg_id = self.send_stream_message(self.iago, "Denmark")

            # Verify that nothing happens if you call it as not the
            # "last client descriptor", in which case the function
            # short-circuits, since the `missedmessage_hook` handler
            # for garbage-collection is only for the user's last queue.
            missedmessage_hook(self.user_profile.id, self.client_descriptor, False)
            mock_enqueue.assert_not_called()

            # Now verify that we called the appropriate enqueue function
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                already_notified={"email_notified": False, "push_notified": False},
            )

    def test_direct_message(self) -> None:
        # By default, email and push notifications should be sent for direct messages
        msg_id = self.send_personal_message(self.iago, self.user_profile)
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                dm_email_notify=True,
                dm_push_notify=True,
                already_notified={"email_notified": True, "push_notified": True},
            )

    def test_enable_offline_email_notifications_setting(self) -> None:
        # When `enable_offline_email_notifications` is off, email notifications
        # should not be sent for direct messages
        do_change_user_setting(
            self.user_profile, "enable_offline_email_notifications", False, acting_user=None
        )
        msg_id = self.send_personal_message(self.iago, self.user_profile)
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                dm_email_notify=False,
                dm_push_notify=True,
                already_notified={"email_notified": False, "push_notified": True},
            )

    def test_mention(self) -> None:
        # By default, email and push notifications should be sent for mentions
        msg_id = self.send_stream_message(
            self.example_user("iago"), "Denmark", content="@**King Hamlet** what's up?"
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                mention_push_notify=True,
                mention_email_notify=True,
                already_notified={"email_notified": True, "push_notified": True},
            )

    def test_enable_offline_push_notifications_setting(self) -> None:
        # When `enable_offline_push_notifications` is off, push notifications should not be sent for mentions
        do_change_user_setting(
            self.user_profile, "enable_offline_push_notifications", False, acting_user=None
        )
        msg_id = self.send_personal_message(self.iago, self.user_profile)
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                dm_email_notify=True,
                dm_push_notify=False,
                already_notified={"email_notified": True, "push_notified": False},
            )

    def test_no_push_device_registered(self) -> None:
        # When `enable_offline_push_notifications` is `true` but no push device registered,
        # push notifications should not be sent.
        do_change_user_setting(
            self.user_profile, "enable_offline_push_notifications", True, acting_user=None
        )
        Device.objects.filter(push_token_id__isnull=False).delete()
        msg_id = self.send_personal_message(self.iago, self.user_profile)
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                dm_email_notify=True,
                dm_push_notify=False,
                already_notified={"email_notified": True, "push_notified": False},
            )

    def test_topic_wildcard_mention(self) -> None:
        # By default, topic wildcard mentions should send notifications, just like regular mentions
        self.send_stream_message(self.user_profile, "Denmark")
        msg_id = self.send_stream_message(self.iago, "Denmark", content="@**topic** what's up?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called()
            args_dict = mock_enqueue.call_args_list[1][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                topic_wildcard_mention_email_notify=True,
                topic_wildcard_mention_push_notify=True,
                already_notified={"email_notified": True, "push_notified": True},
            )

    def test_topic_wildcard_mention_in_muted_stream(self) -> None:
        # Topic wildcard mentions in muted streams don't notify.
        self.change_subscription_properties({"is_muted": True})
        self.send_stream_message(self.user_profile, "Denmark")
        msg_id = self.send_stream_message(self.iago, "Denmark", content="@**topic** what's up?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called()
            args_dict = mock_enqueue.call_args_list[1][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                topic_wildcard_mention_email_notify=False,
                topic_wildcard_mention_push_notify=False,
                already_notified={"email_notified": False, "push_notified": False},
            )

    def test_topic_wildcard_mention_in_muted_topic(self) -> None:
        # Topic wildcard mentions in muted topics don't notify.
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "mutingtest",
            visibility_policy=UserTopic.VisibilityPolicy.MUTED,
        )
        self.send_stream_message(self.user_profile, "Denmark")
        msg_id = self.send_stream_message(
            self.iago, "Denmark", topic_name="mutingtest", content="@**topic** what's up?"
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called()
            args_dict = mock_enqueue.call_args_list[1][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                topic_wildcard_mention_email_notify=False,
                topic_wildcard_mention_push_notify=False,
                already_notified={"email_notified": False, "push_notified": False},
            )

    def test_stream_wildcard_mention(self) -> None:
        # By default, stream wildcard mentions should send notifications, just like regular mentions
        msg_id = self.send_stream_message(self.iago, "Denmark", content="@**all** what's up?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                stream_wildcard_mention_email_notify=True,
                stream_wildcard_mention_push_notify=True,
                already_notified={"email_notified": True, "push_notified": True},
            )

    def test_stream_wildcard_mention_in_muted_stream(self) -> None:
        # stream wildcard mentions in muted streams don't notify.
        self.change_subscription_properties({"is_muted": True})
        msg_id = self.send_stream_message(self.iago, "Denmark", content="@**all** what's up?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                stream_wildcard_mention_email_notify=False,
                stream_wildcard_mention_push_notify=False,
                message_id=msg_id,
                user_id=self.user_profile.id,
                already_notified={"email_notified": False, "push_notified": False},
            )

    def test_wildcard_mentions_notify_stream_specific_setting_in_muted_stream(self) -> None:
        # If wildcard_mentions_notify=True for a muted channel,
        # it overrides channel muting and notifies user.
        self.change_subscription_properties({"is_muted": True, "wildcard_mentions_notify": True})
        msg_id = self.send_stream_message(self.iago, "Denmark", content="@**all** what's up?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                stream_wildcard_mention_email_notify=True,
                stream_wildcard_mention_push_notify=True,
                message_id=msg_id,
                user_id=self.user_profile.id,
                already_notified={"email_notified": True, "push_notified": True},
            )

    def test_stream_wildcard_mention_in_muted_topic(self) -> None:
        # stream wildcard mentions in muted topics don't notify.
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "mutingtest",
            visibility_policy=UserTopic.VisibilityPolicy.MUTED,
        )
        msg_id = self.send_stream_message(
            self.iago, "Denmark", topic_name="mutingtest", content="@**all** what's up?"
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                stream_wildcard_mention_email_notify=False,
                stream_wildcard_mention_push_notify=False,
                message_id=msg_id,
                user_id=self.user_profile.id,
                already_notified={"email_notified": False, "push_notified": False},
            )

    def test_wildcard_mentions_notify_stream_specific_setting_in_muted_topic(self) -> None:
        # Even with channel-specific wildcard_mentions_notify=True,
        # muted topics should still suppress notifications.
        self.change_subscription_properties({"wildcard_mentions_notify": True})
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "mutingtest",
            visibility_policy=UserTopic.VisibilityPolicy.MUTED,
        )
        msg_id = self.send_stream_message(
            self.iago, "Denmark", topic_name="mutingtest", content="@**all** what's up?"
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                stream_wildcard_mention_email_notify=False,
                stream_wildcard_mention_push_notify=False,
                message_id=msg_id,
                user_id=self.user_profile.id,
                already_notified={"email_notified": False, "push_notified": False},
            )

    def test_wildcard_mentions_notify_global_setting(self) -> None:
        # With wildcard_mentions_notify=False for a user, we treat the user as not mentioned.
        do_change_user_setting(
            self.user_profile, "wildcard_mentions_notify", False, acting_user=None
        )
        msg_id = self.send_stream_message(self.iago, "Denmark", content="@**all** what's up?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                stream_wildcard_mention_email_notify=False,
                stream_wildcard_mention_push_notify=False,
                already_notified={"email_notified": False, "push_notified": False},
            )

    def test_wildcard_mentions_notify_stream_specific_setting(
        self,
    ) -> None:
        # If wildcard_mentions_notify=True for a stream and False for a user, we treat the user
        # as mentioned for that stream.
        do_change_user_setting(
            self.user_profile, "wildcard_mentions_notify", False, acting_user=None
        )
        self.change_subscription_properties({"wildcard_mentions_notify": True})
        msg_id = self.send_stream_message(self.iago, "Denmark", content="@**all** what's up?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                stream_wildcard_mention_email_notify=True,
                stream_wildcard_mention_push_notify=True,
                already_notified={"email_notified": True, "push_notified": True},
            )

    def test_wildcard_mentions_notify_global_setting_is_a_wrapper(self) -> None:
        # If email notifications for direct messages and mentions themselves have been turned off,
        # even turning on `wildcard_mentions_notify` should not send email notifications
        do_change_user_setting(
            self.user_profile, "enable_offline_email_notifications", False, acting_user=None
        )
        do_change_user_setting(
            self.user_profile, "wildcard_mentions_notify", True, acting_user=None
        )
        msg_id = self.send_stream_message(self.iago, "Denmark", content="@**all** what's up?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            # We've turned off email notifications for personal mentions, but push notifications
            # for personal mentions are still on.
            # Because `wildcard_mentions_notify` is True, a message with `@all` should follow the
            # personal mention settings
            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                stream_wildcard_mention_email_notify=False,
                stream_wildcard_mention_push_notify=True,
                already_notified={"email_notified": False, "push_notified": True},
            )

    def test_wildcard_mentions_notify_stream_specific_setting_is_a_wrapper(self) -> None:
        # Similar to the above test, but for the stream-specific version of the setting
        self.change_subscription_properties({"wildcard_mentions_notify": True})
        do_change_user_setting(
            self.user_profile, "enable_offline_email_notifications", False, acting_user=None
        )
        msg_id = self.send_stream_message(self.iago, "Denmark", content="@**all** what's up?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                stream_wildcard_mention_email_notify=False,
                stream_wildcard_mention_push_notify=True,
                already_notified={"email_notified": False, "push_notified": True},
            )

    def test_user_group_mention(self) -> None:
        hamlet_and_cordelia = check_add_user_group(
            self.cordelia.realm,
            "hamlet_and_cordelia",
            [self.user_profile, self.cordelia],
            acting_user=self.user_profile,
        )
        msg_id = self.send_stream_message(
            self.iago, "Denmark", content="@*hamlet_and_cordelia* what's up?"
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                mention_push_notify=True,
                mention_email_notify=True,
                mentioned_user_group_id=hamlet_and_cordelia.id,
                already_notified={"email_notified": True, "push_notified": True},
            )

    def test_stream_push_notify_global_setting(self) -> None:
        do_change_user_setting(
            self.user_profile, "enable_stream_push_notifications", True, acting_user=None
        )
        msg_id = self.send_stream_message(self.iago, "Denmark", content="what's up everyone?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                stream_push_notify=True,
                stream_email_notify=False,
                already_notified={"email_notified": False, "push_notified": True},
            )

    def test_stream_email_notify_global_setting(self) -> None:
        do_change_user_setting(
            self.user_profile, "enable_stream_email_notifications", True, acting_user=None
        )
        msg_id = self.send_stream_message(self.iago, "Denmark", content="what's up everyone?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                stream_push_notify=False,
                stream_email_notify=True,
                already_notified={"email_notified": True, "push_notified": False},
            )

    def test_stream_push_notify_global_setting_with_muted_stream(self) -> None:
        # Push notification should not be sent
        do_change_user_setting(
            self.user_profile, "enable_stream_push_notifications", True, acting_user=None
        )
        self.change_subscription_properties({"is_muted": True})
        msg_id = self.send_stream_message(self.iago, "Denmark", content="what's up everyone?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                already_notified={"email_notified": False, "push_notified": False},
            )

    def test_stream_email_notify_global_setting_with_muted_topic(self) -> None:
        # Email notification should not be sent
        do_change_user_setting(
            self.user_profile, "enable_stream_email_notifications", True, acting_user=None
        )
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "mutingtest",
            visibility_policy=UserTopic.VisibilityPolicy.MUTED,
        )
        msg_id = self.send_stream_message(
            self.iago, "Denmark", topic_name="mutingtest", content="what's up everyone?"
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                already_notified={"email_notified": False, "push_notified": False},
            )

    def test_stream_push_notify_stream_specific_setting(self) -> None:
        self.change_subscription_properties({"push_notifications": True})
        msg_id = self.send_stream_message(self.iago, "Denmark", content="what's up everyone?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                stream_push_notify=True,
                stream_email_notify=False,
                already_notified={"email_notified": False, "push_notified": True},
            )

    def test_stream_email_notify_stream_specific_setting(self) -> None:
        self.change_subscription_properties({"email_notifications": True})
        msg_id = self.send_stream_message(self.iago, "Denmark", content="what's up everyone?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                stream_push_notify=False,
                stream_email_notify=True,
                already_notified={"email_notified": True, "push_notified": False},
            )

    def test_stream_push_notify_stream_specific_setting_with_muted_topic(self) -> None:
        # Push notification should not be sent
        self.change_subscription_properties({"push_notifications": True})
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "mutingtest",
            visibility_policy=UserTopic.VisibilityPolicy.MUTED,
        )
        msg_id = self.send_stream_message(
            self.iago,
            "Denmark",
            content="what's up everyone?",
            topic_name="mutingtest",
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                already_notified={"email_notified": False, "push_notified": False},
            )

    def test_stream_email_notify_stream_specific_setting_with_muted_stream(self) -> None:
        # Email notification should not be sent
        self.change_subscription_properties({"email_notifications": True, "is_muted": True})
        msg_id = self.send_stream_message(self.iago, "Denmark", content="what's up everyone?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                already_notified={"email_notified": False, "push_notified": False},
            )

    def test_stream_email_and_push_notify_unmuted_topic_muted_stream_with_all_notifications_turned_off(
        self,
    ) -> None:
        # Both push and email notifications should not be sent
        self.change_subscription_properties({"is_muted": True})
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "unmutingtest",
            visibility_policy=UserTopic.VisibilityPolicy.UNMUTED,
        )
        msg_id = self.send_stream_message(
            self.iago,
            "Denmark",
            content="what's up everyone?",
            topic_name="unmutingtest",
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                already_notified={"email_notified": False, "push_notified": False},
            )

    def test_stream_email_and_push_notify_unmuted_topic_muted_stream_with_global_setting_turned_on(
        self,
    ) -> None:
        # Both push and email notifications should be sent
        do_change_user_setting(
            self.user_profile, "enable_stream_push_notifications", True, acting_user=None
        )
        do_change_user_setting(
            self.user_profile, "enable_stream_email_notifications", True, acting_user=None
        )
        self.change_subscription_properties({"is_muted": True})
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "unmutingtest",
            visibility_policy=UserTopic.VisibilityPolicy.UNMUTED,
        )
        msg_id = self.send_stream_message(
            self.iago,
            "Denmark",
            content="what's up everyone?",
            topic_name="unmutingtest",
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                stream_push_notify=True,
                stream_email_notify=True,
                already_notified={"email_notified": True, "push_notified": True},
            )

    def test_stream_email_and_push_notify_unmuted_topic_muted_stream_with_stream_setting_turned_on(
        self,
    ) -> None:
        # Both push and email notifications should be sent
        self.change_subscription_properties(
            {"push_notifications": True, "email_notifications": True, "is_muted": True}
        )
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "unmutingtest",
            visibility_policy=UserTopic.VisibilityPolicy.UNMUTED,
        )
        msg_id = self.send_stream_message(
            self.iago,
            "Denmark",
            content="what's up everyone?",
            topic_name="unmutingtest",
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                stream_push_notify=True,
                stream_email_notify=True,
                already_notified={"email_notified": True, "push_notified": True},
            )

    def test_stream_email_and_push_notify_unmuted_topic_and_unmuted_stream(
        self,
    ) -> None:
        # Both push and email notifications should be not sent
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "unmutingtest",
            visibility_policy=UserTopic.VisibilityPolicy.UNMUTED,
        )
        msg_id = self.send_stream_message(
            self.iago,
            "Denmark",
            content="what's up everyone?",
            topic_name="unmutingtest",
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                already_notified={"email_notified": False, "push_notified": False},
            )

    def test_followed_topic_email_and_push_notify(self) -> None:
        # messages sent in followed topics should send both email and push notifications.
        do_change_user_setting(
            self.user_profile, "enable_followed_topic_email_notifications", True, acting_user=None
        )
        do_change_user_setting(
            self.user_profile, "enable_followed_topic_push_notifications", True, acting_user=None
        )
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "followed_topic_test",
            visibility_policy=UserTopic.VisibilityPolicy.FOLLOWED,
        )
        msg_id = self.send_stream_message(
            self.iago, "Denmark", content="what's up everyone?", topic_name="followed_topic_test"
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                followed_topic_email_notify=True,
                followed_topic_push_notify=True,
                already_notified={"email_notified": True, "push_notified": True},
            )

    def test_followed_topic_email_notify_global_setting(self) -> None:
        do_change_user_setting(
            self.user_profile, "enable_followed_topic_email_notifications", False, acting_user=None
        )
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "followed_topic_test",
            visibility_policy=UserTopic.VisibilityPolicy.FOLLOWED,
        )
        msg_id = self.send_stream_message(
            self.iago, "Denmark", content="what's up everyone?", topic_name="followed_topic_test"
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                followed_topic_email_notify=False,
                followed_topic_push_notify=True,
                already_notified={"email_notified": False, "push_notified": True},
            )

    def test_followed_topic_push_notify_global_setting(self) -> None:
        do_change_user_setting(
            self.user_profile, "enable_followed_topic_push_notifications", False, acting_user=None
        )
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "followed_topic_test",
            visibility_policy=UserTopic.VisibilityPolicy.FOLLOWED,
        )
        msg_id = self.send_stream_message(
            self.iago, "Denmark", content="what's up everyone?", topic_name="followed_topic_test"
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                followed_topic_email_notify=True,
                followed_topic_push_notify=False,
                already_notified={"email_notified": True, "push_notified": False},
            )

    def test_topic_wildcard_mention_in_followed_topic_notify(self) -> None:
        do_change_user_setting(
            self.user_profile, "wildcard_mentions_notify", False, acting_user=None
        )
        do_change_user_setting(
            self.user_profile, "enable_followed_topic_email_notifications", False, acting_user=None
        )
        do_change_user_setting(
            self.user_profile, "enable_followed_topic_push_notifications", False, acting_user=None
        )

        # By default, wildcard mentions in followed topics should send notifications, just like regular mentions.
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "followed_topic_test",
            visibility_policy=UserTopic.VisibilityPolicy.FOLLOWED,
        )
        self.send_stream_message(self.user_profile, "Denmark", topic_name="followed_topic_test")
        msg_id = self.send_stream_message(
            self.iago, "Denmark", content="@**topic** what's up?", topic_name="followed_topic_test"
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called()
            args_dict = mock_enqueue.call_args_list[1][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                topic_wildcard_mention_in_followed_topic_email_notify=True,
                topic_wildcard_mention_in_followed_topic_push_notify=True,
                already_notified={"email_notified": True, "push_notified": True},
            )

    def test_stream_wildcard_mention_in_followed_topic_notify(self) -> None:
        do_change_user_setting(
            self.user_profile, "wildcard_mentions_notify", False, acting_user=None
        )
        do_change_user_setting(
            self.user_profile, "enable_followed_topic_email_notifications", False, acting_user=None
        )
        do_change_user_setting(
            self.user_profile, "enable_followed_topic_push_notifications", False, acting_user=None
        )

        # By default, wildcard mentions in followed topics should send notifications, just like regular mentions.
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "followed_topic_test",
            visibility_policy=UserTopic.VisibilityPolicy.FOLLOWED,
        )
        msg_id = self.send_stream_message(
            self.iago, "Denmark", content="@**all** what's up?", topic_name="followed_topic_test"
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                stream_wildcard_mention_in_followed_topic_email_notify=True,
                stream_wildcard_mention_in_followed_topic_push_notify=True,
                already_notified={"email_notified": True, "push_notified": True},
            )

    def test_topic_wildcard_mention_in_followed_topic_muted_stream(self) -> None:
        # By default, topic wildcard mentions in a followed topic with muted stream DO notify.
        do_change_user_setting(
            self.user_profile, "wildcard_mentions_notify", False, acting_user=None
        )
        do_change_user_setting(
            self.user_profile, "enable_followed_topic_email_notifications", False, acting_user=None
        )
        do_change_user_setting(
            self.user_profile, "enable_followed_topic_push_notifications", False, acting_user=None
        )

        self.change_subscription_properties({"is_muted": True})
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "test",
            visibility_policy=UserTopic.VisibilityPolicy.FOLLOWED,
        )
        self.send_stream_message(self.user_profile, "Denmark")

        msg_id = self.send_stream_message(self.iago, "Denmark", content="@**topic** what's up?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called()
            args_dict = mock_enqueue.call_args_list[1][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                topic_wildcard_mention_in_followed_topic_email_notify=True,
                topic_wildcard_mention_in_followed_topic_push_notify=True,
                already_notified={"email_notified": True, "push_notified": True},
            )

    def test_stream_wildcard_mention_in_followed_topic_muted_stream(self) -> None:
        # By default, stream wildcard mentions in a followed topic with muted stream DO notify.
        do_change_user_setting(
            self.user_profile, "wildcard_mentions_notify", False, acting_user=None
        )
        do_change_user_setting(
            self.user_profile, "enable_followed_topic_email_notifications", False, acting_user=None
        )
        do_change_user_setting(
            self.user_profile, "enable_followed_topic_push_notifications", False, acting_user=None
        )

        self.change_subscription_properties({"is_muted": True})
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "test",
            visibility_policy=UserTopic.VisibilityPolicy.FOLLOWED,
        )
        self.send_stream_message(self.user_profile, "Denmark")

        msg_id = self.send_stream_message(self.iago, "Denmark", content="@**all** what's up?")
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called()
            args_dict = mock_enqueue.call_args_list[1][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                stream_wildcard_mention_in_followed_topic_email_notify=True,
                stream_wildcard_mention_in_followed_topic_push_notify=True,
                already_notified={"email_notified": True, "push_notified": True},
            )

    def test_followed_topic_wildcard_mentions_notify_global_setting(self) -> None:
        do_change_user_setting(
            self.user_profile, "wildcard_mentions_notify", False, acting_user=None
        )
        do_change_user_setting(
            self.user_profile, "enable_followed_topic_email_notifications", False, acting_user=None
        )
        do_change_user_setting(
            self.user_profile, "enable_followed_topic_push_notifications", False, acting_user=None
        )

        # Now, disabling `enable_followed_topic_wildcard_mentions_notify` should result in no notifications.
        do_change_user_setting(
            self.user_profile,
            "enable_followed_topic_wildcard_mentions_notify",
            False,
            acting_user=None,
        )
        do_set_user_topic_visibility_policy(
            self.user_profile,
            get_stream("Denmark", self.user_profile.realm),
            "followed_topic_test",
            visibility_policy=UserTopic.VisibilityPolicy.FOLLOWED,
        )
        msg_id = self.send_stream_message(
            self.iago, "Denmark", content="@**all** what's up?", topic_name="followed_topic_test"
        )
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                already_notified={"email_notified": False, "push_notified": False},
            )

    def test_muted_sender(self) -> None:
        do_mute_user(self.user_profile, self.iago)
        msg_id = self.send_personal_message(self.iago, self.user_profile)
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                dm_push_notify=True,
                dm_email_notify=True,
                sender_is_muted=True,
                already_notified={"email_notified": False, "push_notified": False},
            )
        # Sending messages with muted users makes use of caching.
        # Cleanup the cache so that we don't mess up other tests.
        cache_delete(key=get_muting_users_cache_key(muted_user_id=self.iago.id))

    def test_bot_recipient(self) -> None:
        # Test that bots don't receive any notifications
        bot_info = {
            "full_name": "The Bot of Hamlet",
            "short_name": "hambot",
            "bot_type": "1",
        }
        result = self.client_post("/json/bots", bot_info)
        response_dict = self.assert_json_success(result)
        hambot = UserProfile.objects.get(id=response_dict["user_id"])

        # Our setUp and tearDown methods handle client descriptor for Hamlet,
        # but we need one for hambot
        hamlet_client_descriptor = self.client_descriptor
        self.client_descriptor = self.allocate_event_queue(hambot)
        msg_id = self.send_personal_message(self.iago, hambot)
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(hambot.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            # Defaults are all False
            self.assert_maybe_enqueue_notifications_call_args(
                user_id=hambot.id,
                args_dict=args_dict,
                message_id=msg_id,
            )
        self.destroy_event_queue(hambot, self.client_descriptor.event_queue.id)
        self.client_descriptor = hamlet_client_descriptor

    # Internal direct messages
    def test_disable_external_notifications(self) -> None:
        # The disable_external_notifications parameter, used for messages sent by welcome bot,
        # should result in no email/push notifications being sent regardless of the message type.
        with self.captureOnCommitCallbacks(execute=True):
            msg_id = internal_send_private_message(
                self.iago, self.user_profile, "Test Content", disable_external_notifications=True
            )
        assert msg_id is not None
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(self.user_profile.id, self.client_descriptor, True)
            mock_enqueue.assert_called_once()
            args_dict = mock_enqueue.call_args_list[0][1]

            self.assert_maybe_enqueue_notifications_call_args(
                args_dict=args_dict,
                message_id=msg_id,
                user_id=self.user_profile.id,
                dm_email_notify=True,
                dm_push_notify=True,
                disable_external_notifications=True,
                # disable_external_notifications parameter set to False would have resulted in
                # already_notified={"email_notified": True, "push_notified": True}
                already_notified={"email_notified": False, "push_notified": False},
            )


class FileReloadLogicTest(ZulipTestCase):
    def test_persistent_queue_filename(self) -> None:
        with self.settings(
            JSON_PERSISTENT_QUEUE_FILENAME_PATTERN="/home/zulip/tornado/event_queues%s.json"
        ):
            self.assertEqual(
                persistent_queue_filename(9800), "/home/zulip/tornado/event_queues.json"
            )
            self.assertEqual(
                persistent_queue_filename(9800, last=True),
                "/home/zulip/tornado/event_queues.json.last",
            )
        with self.settings(
            JSON_PERSISTENT_QUEUE_FILENAME_PATTERN="/home/zulip/tornado/event_queues%s.json",
            TORNADO_PROCESSES=4,
        ):
            self.assertEqual(
                persistent_queue_filename(9800), "/home/zulip/tornado/event_queues.9800.json"
            )
            self.assertEqual(
                persistent_queue_filename(9800, last=True),
                "/home/zulip/tornado/event_queues.9800.last.json",
            )


class PruneInternalDataTest(ZulipTestCase):
    def test_prune_internal_data(self) -> None:
        user_profile = self.example_user("hamlet")
        queue_data = dict(
            all_public_streams=True,
            apply_markdown=True,
            client_gravatar=True,
            client_type_name="website",
            event_types=["message"],
            last_connection_time=time.time(),
            queue_timeout=600,
            realm_id=user_profile.realm.id,
            user_profile_id=user_profile.id,
        )
        client = allocate_client_descriptor(queue_data)
        self.assertTrue(client.event_queue.empty())

        self.send_stream_message(
            self.example_user("iago"), "Denmark", content="@**King Hamlet** what's up?"
        )
        self.send_stream_message(
            self.example_user("iago"), "Denmark", content="@**all** what's up?"
        )
        self.send_personal_message(self.example_user("iago"), user_profile)

        events = client.event_queue.contents()
        self.assert_length(events, 3)
        self.assertFalse("internal_data" in events[0])
        self.assertFalse("internal_data" in events[1])
        self.assertFalse("internal_data" in events[2])

        events = client.event_queue.contents(include_internal_data=True)
        self.assertTrue("internal_data" in events[0])
        self.assertTrue("internal_data" in events[1])
        self.assertTrue("internal_data" in events[2])


class EventFanoutTest(ZulipTestCase):
    def allocate(self, user: UserProfile, **options: Any) -> ClientDescriptor:
        return allocate_client_descriptor(
            {
                "all_public_streams": False,
                "apply_markdown": True,
                "client_type_name": "website",
                "event_types": None,
                "last_connection_time": time.time(),
                "queue_timeout": None,
                "realm_id": user.realm_id,
                "user_profile_id": user.id,
                **options,
            }
        )

    def test_native_client_capabilities_and_recipient_order(self) -> None:
        native = native_event_queue._select_event_recipients
        if native is None:
            self.skipTest("Rust event fanout is disabled")
        legacy_user = self.example_user("othello")
        modern_user = self.example_user("hamlet")
        modern = self.allocate(
            modern_user,
            event_types=["user_topic", "muted_topics", "user_group", "stream", "typing"],
            stream_typing_notifications=True,
            include_deactivated_groups=True,
            archived_channels=True,
        )
        legacy = self.allocate(legacy_user)
        users = [legacy_user.id, modern_user.id, legacy_user.id]
        cases: list[tuple[dict[str, Any], list[ClientDescriptor]]] = [
            ({"type": "muted_topics"}, [legacy, legacy]),
            ({"type": "typing", "stream_id": 1}, [modern]),
            ({"type": "typing"}, [legacy, modern, legacy]),
            ({"type": "user_group", "op": "remove"}, [legacy, legacy]),
            ({"type": "user_group", "op": "update", "data": {"deactivated": True}}, [modern]),
            ({"type": "stream", "op": "update", "property": "is_archived"}, [modern]),
        ]

        def select_native(*args: Any) -> Any:
            selected = native(*args)
            self.assertIsNotNone(selected)
            return selected

        with mock.patch.object(
            native_event_queue, "_select_event_recipients", side_effect=select_native
        ) as select:
            for event, expected in cases:
                self.assertEqual(list(clients_accepting_event(event, users)), expected)
            self.assertEqual(select.call_count, len(cases))
            self.assertEqual(
                list(clients_accepting_event(cases[0][0], iter(users))), [legacy, legacy]
            )
            self.assertEqual(select.call_count, len(cases))
        with mock.patch.object(legacy, "accepts_event", return_value=False):
            self.assertEqual(list(clients_accepting_event(cases[2][0], users)), [modern])

    def test_native_message_recipients_preserve_guest_access_and_sender_flags(self) -> None:
        native = native_event_queue._select_message_recipients
        if native is None:
            self.skipTest("Rust event fanout is disabled")
        member = self.example_user("hamlet")
        guest = self.example_user("cordelia")
        watcher = self.allocate(self.example_user("othello"), all_public_streams=True)
        guest_watcher = self.allocate(guest, all_public_streams=True)
        member_watcher = self.allocate(member, all_public_streams=True)
        member_client = self.allocate(member)
        message = {
            "stream_name": "general",
            "realm_id": member.realm_id,
            "realm_guest_user_ids": [guest.id],
            "sender_queue_id": member_client.event_queue.id,
        }
        flags = ["read", "mentioned"]
        users = [{"id": member.id, "flags": flags}]
        member_clients = [member_watcher, member_client]
        cases = [
            (message, users, [watcher, *member_clients]),
            ({**message, "is_web_public": True}, users, [watcher, guest_watcher, *member_clients]),
            ({**message, "invite_only": True}, users, member_clients),
            ({}, users, member_clients),
            (
                message,
                [*users, {"id": guest.id, "flags": ["mentioned"]}],
                [watcher, *member_clients, guest_watcher],
            ),
        ]

        def select_native(*args: Any) -> Any:
            selected = native(*args)
            self.assertIsNotNone(selected)
            return selected

        for event, recipients, expected in cases:
            with mock.patch.object(native_event_queue, "_select_message_recipients", None):
                reference = get_client_info_for_message_event(event, recipients)
            with mock.patch.object(
                native_event_queue, "_select_message_recipients", side_effect=select_native
            ) as select:
                actual = get_client_info_for_message_event(event, recipients)
                select.assert_called_once()
            self.assertEqual(actual, reference)
            self.assertEqual([item["client"] for item in actual.values()], expected)
            self.assertIs(actual[member_client.event_queue.id]["flags"], flags)
        self.assertTrue(
            get_client_info_for_message_event(message, users)[member_client.event_queue.id][
                "is_sender"
            ]
        )


class EventQueueTest(ZulipTestCase):
    def test_saved_snippet_create_audit_and_owner_queue(self) -> None:
        owner = self.example_user("hamlet")
        other = self.example_user("othello")

        def allocate(user_id: int, event_types: list[str]) -> ClientDescriptor:
            return allocate_client_descriptor(
                dict(
                    all_public_streams=False,
                    apply_markdown=True,
                    client_type_name="website",
                    event_types=event_types,
                    last_connection_time=time.time(),
                    queue_timeout=0,
                    realm_id=owner.realm_id,
                    user_profile_id=user_id,
                )
            )

        owner_queue = allocate(owner.id, ["saved_snippets"]).event_queue
        other_queue = allocate(other.id, ["saved_snippets"]).event_queue
        excluded_queue = allocate(owner.id, ["message"]).event_queue
        with self.capture_send_event_calls(expected_num_events=1) as notices:
            result = self.api_post(
                owner,
                "/api/v1/saved_snippets",
                {"title": "  یادداشت ☃ ", "content": "**Welcome**"},
            )
            snippet_id = self.assert_json_success(result)["saved_snippet_id"]
            self.assertEqual(notices, [])

        saved = SavedSnippet.objects.get(id=snippet_id)
        self.assertEqual(saved.title, "یادداشت ☃")
        self.assertEqual(saved.user_profile_id, owner.id)
        audit = RealmAuditLog.objects.get(
            realm_id=owner.realm_id,
            acting_user_id=owner.id,
            modified_user_id=owner.id,
            event_type=AuditLogEventType.SAVED_SNIPPET_CREATED,
        )
        self.assertEqual(audit.extra_data, {"saved_snippet_id": snippet_id})
        self.assertGreaterEqual(audit.event_time, saved.date_created)

        process_notification(notices[0])
        events = owner_queue.contents()
        self.assert_length(events, 1)
        self.assertEqual(
            {key: value for key, value in events[0].items() if key != "id"},
            {"type": "saved_snippets", "op": "add", "saved_snippet": saved.to_api_dict()},
        )
        self.assertEqual(other_queue.contents(), [])
        self.assertEqual(excluded_queue.contents(), [])

    def test_real_delete_event_empty_topic_and_client_capabilities(self) -> None:
        user = self.example_user("iago")
        stream = self.make_stream("Delete empty topic")
        self.subscribe(user, stream.name)
        first = self.send_stream_message(user, stream.name)
        deleting = self.send_stream_message(user, stream.name, topic_name="")

        def allocate(*, modern_topic: bool, bulk: bool) -> ClientDescriptor:
            return allocate_client_descriptor(
                dict(
                    all_public_streams=False,
                    apply_markdown=True,
                    client_type_name="ZulipFlutter",
                    event_types=["delete_message"],
                    empty_topic_name=modern_topic,
                    bulk_message_deletion=bulk,
                    last_connection_time=time.time(),
                    queue_timeout=0,
                    realm_id=user.realm_id,
                    user_profile_id=user.id,
                )
            )

        modern = allocate(modern_topic=True, bulk=True)
        old_topic = allocate(modern_topic=False, bulk=True)
        legacy = allocate(modern_topic=False, bulk=False)
        with self.capture_send_event_calls(expected_num_events=1) as notices:
            result = self.api_delete(user, f"/api/v1/messages/{deleting}")
        self.assert_json_success(result)
        self.assertFalse(Message.objects.filter(id=deleting).exists())
        self.assertTrue(Message.objects.filter(id=first).exists())
        process_notification(notices[0])
        self.assert_length(modern.event_queue.contents(), 1)
        self.assert_length(old_topic.event_queue.contents(), 1)
        self.assert_length(legacy.event_queue.contents(), 1)
        original = modern.event_queue.contents()[0]
        self.assertEqual(original["message_ids"], [deleting])
        self.assertEqual(original["topic"], "")
        expected_bulk = original | {"topic": Message.EMPTY_TOPIC_FALLBACK_NAME}
        self.assertEqual(old_topic.event_queue.contents()[0], expected_bulk)
        expected_single = expected_bulk | {"message_id": deleting}
        del expected_single["message_ids"]
        self.assertEqual(legacy.event_queue.contents()[0], expected_single)
        self.assertEqual(notices[0]["event"]["topic"], "")
        with mock.patch.object(
            native_event_queue, "_build_client_delete_empty_topic_fallback", None
        ):
            self.assertIsNone(
                native_event_queue.client_delete_empty_topic_fallback(
                    notices[0]["event"], Message.EMPTY_TOPIC_FALLBACK_NAME
                )
            )

    def test_prepared_single_message_deletion_matches_client_contract(self) -> None:
        payload: dict[str, object] = {
            "type": "delete_message",
            "message_ids": [23, 8, 23],
            "topic": "",
            "shared": ["موضوع"],
        }
        events = (payload, MappingProxyType(payload), payload | {"message_id": 0})
        for event in events:
            with self.subTest(event=event):
                modern = mock.Mock(empty_topic_name=True, bulk_message_deletion=True)
                legacy = mock.Mock(empty_topic_name=False, bulk_message_deletion=False)
                legacy_topics = mock.Mock(empty_topic_name=True, bulk_message_deletion=False)
                rejected = mock.Mock(empty_topic_name=False, bulk_message_deletion=False)
                rejected.accepts_event.return_value = False
                with mock.patch(
                    "zerver.tornado.event_queue.get_client_descriptors_for_user",
                    return_value=[modern, legacy, legacy_topics, rejected],
                ):
                    process_deletion_event(event, [123])
                rejected.add_event.assert_not_called()
                for client in (modern, legacy, legacy_topics, rejected):
                    self.assertIs(client.accepts_event.call_args.args[0], event)
                self.assertIs(modern.add_event.call_args.args[0], event)
                for client, topic in (
                    (legacy, Message.EMPTY_TOPIC_FALLBACK_NAME),
                    (legacy_topics, ""),
                ):
                    deliveries = [call.args[0] for call in client.add_event.call_args_list]
                    self.assertEqual(
                        [delivery["message_id"] for delivery in deliveries], [23, 8, 23]
                    )
                    self.assert_length(deliveries, 3)
                    for delivery in deliveries:
                        expected = dict(event) | {
                            "topic": topic,
                            "message_id": delivery["message_id"],
                        }
                        del expected["message_ids"]
                        self.assertEqual(list(delivery.items()), list(expected.items()))
                        self.assertIs(delivery["shared"], payload["shared"])
                    self.assertEqual(len({id(delivery) for delivery in deliveries}), 3)
                self.assertEqual(event["topic"], "")
                self.assertEqual(event["message_ids"], [23, 8, 23])

    def test_message_update_overlay_preserves_field_order_and_input(self) -> None:
        class UnusualKey(str):
            __slots__ = ()

        shared = ["مرجع"]
        flags = ["read"]
        original = {"type": "update_message", "message_id": 45, "flags": [], "shared": shared}
        fields = {"new": "جدید", "id": 123, "flags": flags, "last": "پایان"}
        for incoming in (fields, MappingProxyType(fields), fields | {UnusualKey("odd"): True}):
            with self.subTest(incoming=incoming):
                client = mock.Mock(empty_topic_name=True)
                with mock.patch(
                    "zerver.tornado.event_queue.get_client_descriptors_for_user",
                    return_value=[client],
                ) as clients:
                    process_message_update_event(original, [incoming])
                clients.assert_called_once_with(123)
                actual = client.add_event.call_args.args[0]
                expected = original | {key: value for key, value in incoming.items() if key != "id"}
                self.assertEqual(list(actual.items()), list(expected.items()))
                self.assertIs(actual["shared"], shared)
                self.assertIs(actual["flags"], flags)
                self.assertNotIn("id", actual)
                self.assertEqual(original["flags"], [])
                self.assertEqual(incoming["id"], 123)

    def test_realm_user_add_internal_marker_and_client_capabilities(self) -> None:
        user = self.example_user("hamlet")
        other = self.example_user("othello")

        def allocate(user_id: int, *, sparse: bool, types: list[str]) -> ClientDescriptor:
            return allocate_client_descriptor(
                dict(
                    all_public_streams=False,
                    apply_markdown=True,
                    client_type_name="website",
                    event_types=types,
                    last_connection_time=time.time(),
                    queue_timeout=0,
                    realm_id=user.realm_id,
                    user_profile_id=user_id,
                    user_list_incomplete=sparse,
                )
            )

        full = allocate(user.id, sparse=False, types=["realm_user"]).event_queue
        sparse = allocate(user.id, sparse=True, types=["realm_user"]).event_queue
        filtered = allocate(user.id, sparse=False, types=["message"]).event_queue
        unrelated = allocate(other.id, sparse=False, types=["realm_user"]).event_queue
        new_person = {"user_id": 401, "full_name": "Unknown user"}
        base: dict[str, object] = {"type": "realm_user", "op": "add", "person": new_person}
        hidden = base | {"inaccessible_user": True}
        public = base | {"inaccessible_user": False}
        legacy_hidden = base | {"inaccessible_user": 1}
        for payload in (hidden, public, MappingProxyType(public), base, legacy_hidden):
            process_notification({"event": payload, "users": [user.id]})
        for queue, count in ((full, 5), (sparse, 3)):
            events = queue.contents()
            self.assert_length(events, count)
            for event in events:
                self.assertEqual({key: value for key, value in event.items() if key != "id"}, base)
        self.assertEqual(filtered.contents(), [])
        self.assertEqual(unrelated.contents(), [])
        self.assertEqual(hidden, base | {"inaccessible_user": True})
        self.assertEqual(public, base | {"inaccessible_user": False})
        self.assertEqual(legacy_hidden, base | {"inaccessible_user": 1})

    def test_draft_edit_updates_owner_queue_and_database(self) -> None:
        owner = self.example_user("hamlet")
        other = self.example_user("othello")
        stream = self.make_stream("Drafts for testing")
        self.subscribe(owner, stream.name)
        path = "/api/v1/drafts"
        initial = {"type": "", "to": [], "topic": "", "content": "Before", "timestamp": 1595505700}
        created = self.assert_json_success(
            self.api_post(owner, path, {"drafts": orjson.dumps([initial]).decode()})
        )
        (draft_id,) = created["ids"]

        def allocate(user_id: int) -> ClientDescriptor:
            return allocate_client_descriptor(
                dict(
                    all_public_streams=False,
                    apply_markdown=True,
                    client_type_name="website",
                    event_types=["drafts"],
                    last_connection_time=time.time(),
                    queue_timeout=0,
                    realm_id=owner.realm_id,
                    user_profile_id=user_id,
                )
            )

        owner_queue = allocate(owner.id).event_queue
        other_queue = allocate(other.id).event_queue
        modified = {
            "type": "stream",
            "to": [stream.id],
            "topic": "عنوان",
            "content": "Revised ☃",
            "timestamp": 1595505800,
        }
        with self.capture_send_event_calls(expected_num_events=1) as notices:
            self.assert_json_success(
                self.api_patch(
                    owner, f"{path}/{draft_id}", {"draft": orjson.dumps(modified).decode()}
                )
            )
            self.assertEqual(notices, [])

        saved = Draft.objects.get(id=draft_id, user_profile=owner)
        self.assertEqual(saved.to_dict(), modified | {"id": draft_id})
        process_notification(notices[0])
        events = owner_queue.contents()
        self.assert_length(events, 1)
        self.assertEqual(
            {key: value for key, value in events[0].items() if key != "id"},
            {"type": "drafts", "op": "update", "draft": saved.to_dict()},
        )
        self.assertEqual(other_queue.contents(), [])

    def test_prepared_sent_message_container_keeps_references(self) -> None:
        payload = {"content": "آزمایش", "id": 123}
        flags = ["read"]
        metadata = {"nested": ["نمونه"]}
        extra = {"internal_data": metadata}
        for incoming in (None, extra, MappingProxyType(extra)):
            with self.subTest(extra=incoming):
                event = native_event_queue.build_client_message_event(payload, flags, incoming)
                self.assertEqual(list(event)[:3], ["type", "message", "flags"])
                self.assertEqual(event["type"], "message")
                self.assertIs(event["message"], payload)
                self.assertIs(event["flags"], flags)
                if incoming is not None:
                    self.assertEqual(list(event)[-1], "internal_data")
                    self.assertIs(event["internal_data"], metadata)

    def test_prepared_notification_metadata_keeps_source_order_and_aliases(self) -> None:
        class UnusualKey(str):
            __slots__ = ()

        nested = ["آزمایش"]
        data = {"user_id": 41, "flags": nested, "mentioned_user_group_id": 17, "after": True}
        for source in (data, data | {UnusualKey("other"): "fallback"}):
            with self.subTest(source=source):
                result = native_event_queue.prepare_message_notification_data(source, None)
                expected = source.copy()
                del expected["user_id"]
                expected["mentioned_user_group_id"] = None
                self.assertEqual(list(result.items()), list(expected.items()))
                self.assertIs(result["flags"], nested)
                self.assertEqual(source["user_id"], 41)
                self.assertEqual(source["mentioned_user_group_id"], 17)
        with self.assertRaisesRegex(KeyError, "user_id"):
            native_event_queue.prepare_message_notification_data({"flags": nested}, None)

    def test_sent_message_event_keeps_local_id_on_sending_queue(self) -> None:
        sender = self.example_user("hamlet")
        recipient = self.example_user("othello")
        outsider = self.example_user("cordelia")
        channel = self.make_stream("Prepared message envelope")
        self.subscribe(sender, channel.name)
        self.subscribe(recipient, channel.name)
        self.login_user(sender)

        def allocate(user_id: int) -> ClientDescriptor:
            return allocate_client_descriptor(
                dict(
                    all_public_streams=False,
                    apply_markdown=True,
                    client_type_name="website",
                    event_types=["message"],
                    empty_topic_name=True,
                    last_connection_time=time.time(),
                    queue_timeout=0,
                    realm_id=sender.realm_id,
                    user_profile_id=user_id,
                )
            )

        send_queue = allocate(sender.id).event_queue
        same_user_queue = allocate(sender.id).event_queue
        receive_queue = allocate(recipient.id).event_queue
        excluded_queue = allocate(outsider.id).event_queue
        with self.capture_send_event_calls(expected_num_events=1) as notices:
            response = self.client_post(
                "/json/messages",
                {
                    "type": "stream",
                    "to": orjson.dumps([channel.id]).decode(),
                    "topic": "عنوان",
                    "content": "Hello ☃",
                    "local_id": "10.5",
                    "queue_id": send_queue.id,
                    "read_by_sender": "true",
                },
            )
            message_id = self.assert_json_success(response)["id"]
        self.assertEqual(Message.objects.get(id=message_id).content, "Hello ☃")
        process_notification(notices[0])
        for queue in (send_queue, same_user_queue, receive_queue):
            (internal_event,) = queue.contents(include_internal_data=True)
            internal = internal_event["internal_data"]
            self.assertNotIn("user_id", internal)
            self.assertIsNone(internal["mentioned_user_group_id"])
            events = queue.contents()
            self.assert_length(events, 1)
            event = events[0]
            self.assertEqual(event["message"]["id"], message_id)
            self.assertEqual(event["type"], "message")
            self.assertNotIn("internal_data", event)
            if queue is send_queue:
                self.assertEqual(event["local_message_id"], "10.5")
            else:
                self.assertNotIn("local_message_id", event)
            self.assertEqual("read" in event["flags"], queue is not receive_queue)
        self.assertEqual(excluded_queue.contents(), [])

    def test_real_message_edit_queues_keep_recipient_flags(self) -> None:
        sender = self.example_user("hamlet")
        recipient = self.example_user("othello")
        outsider = self.example_user("cordelia")
        message_id = self.send_personal_message(sender, recipient, content="Before")

        def allocate(user_id: int) -> ClientDescriptor:
            return allocate_client_descriptor(
                dict(
                    all_public_streams=False,
                    apply_markdown=True,
                    client_type_name="website",
                    event_types=["update_message"],
                    empty_topic_name=True,
                    last_connection_time=time.time(),
                    queue_timeout=0,
                    realm_id=sender.realm_id,
                    user_profile_id=user_id,
                )
            )

        send_queue = allocate(sender.id).event_queue
        receive_queue = allocate(recipient.id).event_queue
        excluded_queue = allocate(outsider.id).event_queue
        with self.capture_send_event_calls(expected_num_events=1) as notices:
            self.assert_json_success(
                self.api_patch(sender, f"/api/v1/messages/{message_id}", {"content": "Revised ☃"})
            )
        self.assertEqual(Message.objects.get(id=message_id).content, "Revised ☃")
        expected_flags = {entry["id"]: entry["flags"] for entry in notices[0]["users"]}
        self.assertIn("read", expected_flags[sender.id])
        self.assertNotIn("read", expected_flags[recipient.id])
        process_notification(notices[0])
        for uid, queue in ((sender.id, send_queue), (recipient.id, receive_queue)):
            events = queue.contents()
            self.assert_length(events, 1)
            self.assertEqual(events[0]["message_id"], message_id)
            self.assertEqual(events[0]["orig_content"], "Before")
            self.assertEqual(events[0]["flags"], expected_flags[uid])
        self.assertEqual(excluded_queue.contents(), [])

    def test_prepared_message_update_topics_per_client(self) -> None:
        class LegacyTopic(str):
            __slots__ = ()

        combinations: list[dict[str, object]] = [
            {ORIG_TOPIC: "", TOPIC_NAME: ""},
            {ORIG_TOPIC: "موضوع"},
            {TOPIC_NAME: ""},
            {ORIG_TOPIC: "", TOPIC_NAME: LegacyTopic("")},
            {ORIG_TOPIC: None, TOPIC_NAME: "عنوان"},
        ]
        for incoming_topics in combinations:
            with self.subTest(topics=incoming_topics):
                modern = mock.Mock(empty_topic_name=True)
                legacy = mock.Mock(empty_topic_name=False)
                another_legacy = mock.Mock(empty_topic_name=False)
                shared = {"sample": ["نمونه"]}
                original = {"type": "update_message", "message_id": 45, "shared": shared}
                event = original | incoming_topics
                with mock.patch(
                    "zerver.tornado.event_queue.get_client_descriptors_for_user",
                    return_value=[modern, legacy, another_legacy],
                ):
                    process_message_update_event(event, [{"id": 123, "flags": ["read"]}])
                modern_event = modern.add_event.call_args.args[0]
                legacy_event = legacy.add_event.call_args.args[0]
                self.assertEqual(
                    list(modern_event.items()), list((event | {"flags": ["read"]}).items())
                )
                expected = modern_event.copy()
                for key in (ORIG_TOPIC, TOPIC_NAME):
                    if expected.get(key) == "":
                        expected[key] = Message.EMPTY_TOPIC_FALLBACK_NAME
                self.assertEqual(list(legacy_event.items()), list(expected.items()))
                self.assertIs(modern_event["shared"], shared)
                self.assertIs(legacy_event["shared"], shared)
                for client in (modern, legacy, another_legacy):
                    self.assertIs(
                        client.accepts_event.call_args.args[0], client.add_event.call_args.args[0]
                    )
                self.assertEqual(another_legacy.add_event.call_args.args[0], legacy_event)
                self.assertIsNot(another_legacy.add_event.call_args.args[0], legacy_event)
                self.assertEqual(event, original | incoming_topics)

    def test_prepared_unread_stream_topics_keep_nested_identity(self) -> None:
        class LegacyTopic(str):
            __slots__ = ()

        for unusual in [False, True]:
            with self.subTest(unusual=unusual):
                shared: dict[str, object] = {"type": "stream", "topic": "", "extra": ["سلام"]}
                rows: dict[str, object] = {
                    "20": shared,
                    "3": {"type": "private", "topic": ""},
                    "1": {"type": "stream", "topic": "موضوع"},
                    "100": shared,
                    "5": {"type": "stream"},
                }
                if unusual:
                    rows["last"] = {"type": "stream", "topic": LegacyTopic("")}
                    self.assertFalse(
                        native_event_queue.rewrite_prepared_unread_stream_topics(
                            rows, Message.EMPTY_TOPIC_FALLBACK_NAME
                        )
                    )
                    self.assertEqual(shared["topic"], "")
                event = {"message_details": rows}
                modern = mock.Mock(empty_topic_name=True)
                legacy = mock.Mock(empty_topic_name=False)
                with mock.patch(
                    "zerver.tornado.event_queue.get_client_descriptors_for_user",
                    return_value=[modern, legacy],
                ):
                    process_mark_message_unread_event(event, [123])
                self.assertIs(modern.add_event.call_args.args[0], event)
                result = legacy.add_event.call_args.args[0]["message_details"]
                self.assertEqual(list(result), list(rows))
                self.assertIs(result["20"], result["100"])
                self.assertIsNot(result["20"], shared)
                self.assertIsNot(result["20"]["extra"], shared["extra"])
                self.assertIs(result["20"]["topic"], Message.EMPTY_TOPIC_FALLBACK_NAME)
                self.assertEqual(shared["topic"], "")
                self.assertEqual(result["3"]["topic"], "")
                self.assertEqual(result["1"]["topic"], "موضوع")
                self.assertNotIn("topic", result["5"])
                if unusual:
                    self.assertIs(result["last"]["topic"], Message.EMPTY_TOPIC_FALLBACK_NAME)

    def test_real_unread_event_empty_topic_legacy_fallback(self) -> None:
        user = self.example_user("hamlet")
        stream = self.make_stream("Unread empty topic")
        self.subscribe(user, stream.name)
        message_id = self.send_stream_message(user, stream.name, topic_name="")
        message = UserMessage.objects.get(user_profile=user, message_id=message_id)
        self.assertTrue(message.flags.read)

        def allocate(
            owner: UserProfile, *, event_type: str, empty_topic_name: bool
        ) -> ClientDescriptor:
            return allocate_client_descriptor(
                dict(
                    all_public_streams=False,
                    apply_markdown=True,
                    client_type_name="ZulipFlutter",
                    event_types=[event_type],
                    empty_topic_name=empty_topic_name,
                    last_connection_time=time.time(),
                    queue_timeout=0,
                    realm_id=owner.realm_id,
                    user_profile_id=owner.id,
                )
            )

        event_type = "update_message_flags"
        modern = allocate(user, event_type=event_type, empty_topic_name=True)
        legacy = allocate(user, event_type=event_type, empty_topic_name=False)
        excluded = allocate(user, event_type="message", empty_topic_name=False)
        other = allocate(self.example_user("iago"), event_type=event_type, empty_topic_name=True)
        with self.capture_send_event_calls(expected_num_events=1) as events:
            result = self.api_post(
                user,
                "/api/v1/messages/flags",
                {"messages": orjson.dumps([message_id]).decode(), "op": "remove", "flag": "read"},
            )
        self.assert_json_success(result)
        message.refresh_from_db()
        self.assertFalse(message.flags.read)

        process_notification(events[0])
        self.assertEqual(excluded.event_queue.contents(), [])
        self.assertEqual(other.event_queue.contents(), [])
        self.assert_length(modern.event_queue.contents(), 1)
        self.assert_length(legacy.event_queue.contents(), 1)
        modern_event = modern.event_queue.contents()[0]
        legacy_event = legacy.event_queue.contents()[0]
        key = str(message_id)
        self.assertEqual(modern_event["message_details"][key]["topic"], "")
        self.assertEqual(
            legacy_event["message_details"][key]["topic"],
            Message.EMPTY_TOPIC_FALLBACK_NAME,
        )
        expected = dict(modern_event)
        expected["message_details"] = {
            key: dict(modern_event["message_details"][key], topic=Message.EMPTY_TOPIC_FALLBACK_NAME)
        }
        self.assertEqual(legacy_event, expected)

    def test_prepared_group_markers_keep_capability_polarity(self) -> None:
        for field, dispatch, suppress_modern in [
            ("for_reactivation", process_user_group_creation_event, True),
            ("deactivated", process_user_group_name_update_event, False),
        ]:
            for marker in [None, False, True, "legacy truthiness"]:
                with self.subTest(field=field, marker=marker):
                    modern = mock.Mock(include_deactivated_groups=True)
                    legacy = mock.Mock(include_deactivated_groups=False)
                    rejected = mock.Mock(include_deactivated_groups=False)
                    rejected.accepts_event.return_value = False
                    shared = {"sample": ["نمونه"]}
                    public_event = {"type": "user_group", "shared": shared}
                    event = public_event | ({field: marker} if marker is not None else {})
                    with mock.patch(
                        "zerver.tornado.event_queue.get_client_descriptors_for_user",
                        return_value=[modern, legacy, rejected],
                    ) as get_clients:
                        dispatch(event, [123])
                    get_clients.assert_called_once_with(123)
                    actual = modern.accepts_event.call_args.args[0]
                    self.assertEqual(list(actual.items()), list(public_event.items()))
                    self.assertIsNot(actual, event)
                    self.assertIs(actual["shared"], shared)
                    if marker is not None:
                        self.assertIs(event[field], marker)
                    self.assertIs(legacy.accepts_event.call_args.args[0], actual)
                    self.assertIs(rejected.accepts_event.call_args.args[0], actual)
                    rejected.add_event.assert_not_called()
                    for client, modern_capability in [(modern, True), (legacy, False)]:
                        if marker and modern_capability == suppress_modern:
                            client.add_event.assert_not_called()
                        else:
                            self.assertIs(client.add_event.call_args.args[0], actual)

    def test_prepared_stream_archive_markers_keep_client_capabilities(self) -> None:
        for field, op, dispatch in [
            ("for_unarchiving", "create", process_stream_creation_event),
            ("for_archiving", "delete", process_stream_deletion_event),
        ]:
            for marker in [None, False, True, "legacy truthiness"]:
                with self.subTest(field=field, marker=marker):
                    modern = mock.Mock(archived_channels=True)
                    legacy = mock.Mock(archived_channels=False)
                    rejected = mock.Mock(archived_channels=False)
                    rejected.accepts_event.return_value = False
                    shared = {"sample": ["نمونه"]}
                    public_event = {"type": "stream", "op": op, "shared": shared}
                    event = public_event | ({field: marker} if marker is not None else {})
                    with mock.patch(
                        "zerver.tornado.event_queue.get_client_descriptors_for_user",
                        return_value=[modern, legacy, rejected],
                    ) as get_clients:
                        dispatch(event, [123])
                    get_clients.assert_called_once_with(123)
                    actual = legacy.add_event.call_args.args[0]
                    self.assertEqual(actual, public_event)
                    self.assertIsNot(actual, event)
                    self.assertIs(actual["shared"], shared)
                    if marker is not None:
                        self.assertIs(event[field], marker)
                    for client in (modern, legacy, rejected):
                        self.assertIs(client.accepts_event.call_args.args[0], actual)
                    rejected.add_event.assert_not_called()
                    if marker:
                        modern.add_event.assert_not_called()
                    else:
                        self.assertIs(modern.add_event.call_args.args[0], actual)

    def test_prepared_empty_topic_fallback_payloads(self) -> None:
        for field, event_type, dispatch in [
            ("topic_name", "user_topic", process_user_topic_event),
            ("topic", "typing", process_stream_typing_notification_event),
        ]:
            for topic in ["", "موضوع", None]:
                with self.subTest(field=field, topic=topic):
                    modern = mock.Mock(empty_topic_name=True)
                    legacy = mock.Mock(empty_topic_name=False)
                    rejected = mock.Mock(empty_topic_name=False)
                    rejected.accepts_event.return_value = False
                    shared = {"sample": ["نمونه"]}
                    event = {
                        "type": event_type,
                        "shared": shared,
                        **({field: topic} if topic is not None else {}),
                    }
                    with mock.patch(
                        "zerver.tornado.event_queue.get_client_descriptors_for_user",
                        return_value=[modern, legacy, rejected],
                    ) as get_clients:
                        dispatch(event, [123])
                    get_clients.assert_called_once_with(123)
                    for client in (modern, legacy, rejected):
                        self.assertIs(client.accepts_event.call_args.args[0], event)
                    rejected.add_event.assert_not_called()
                    self.assertIs(modern.add_event.call_args.args[0], event)
                    actual = legacy.add_event.call_args.args[0]
                    if topic == "":
                        self.assertIsNot(actual, event)
                        self.assertEqual(event[field], "")
                        self.assertEqual(actual, event | {field: Message.EMPTY_TOPIC_FALLBACK_NAME})
                        self.assertIs(actual["shared"], shared)
                    else:
                        self.assertIs(actual, event)

    def test_prepared_legacy_profile_fields_event_keeps_deep_copy(self) -> None:
        original: dict[str, list[dict[str, object]]] = {
            "fields": [
                {"type": CustomProfileField.PRONOUNS, "extra": {"sample": ["نمونه"]}},
                {"type": CustomProfileField.PARAGRAPH},
            ],
        }
        actual = build_legacy_profile_fields_event(original)
        with mock.patch.object(
            native_event_queue, "_build_prepared_legacy_profile_fields_event", None
        ):
            expected = build_legacy_profile_fields_event(original)
        self.assertEqual(orjson.dumps(actual), orjson.dumps(expected))
        self.assertEqual(actual["fields"][0]["type"], CustomProfileField.SHORT_TEXT)
        self.assertEqual(actual["fields"][1]["type"], CustomProfileField.PARAGRAPH)
        self.assertEqual(original["fields"][0]["type"], CustomProfileField.PRONOUNS)
        self.assertIsNot(actual["fields"][0]["extra"], original["fields"][0]["extra"])

    def test_prepared_realm_emoji_events_preserve_legacy_and_new_payloads(self) -> None:
        row = {"name": "سلام", "deactivated": False}
        rows = {"4": row}
        event = {"type": "realm_emoji", "op": "add", "emoji": row, "realm_emoji": rows}
        inputs: tuple[Mapping[str, object], ...] = (event, MappingProxyType(event))
        for data in inputs:
            actual = build_client_realm_emoji_events(data)
            with mock.patch.object(
                native_event_queue, "_build_prepared_client_realm_emoji_events", None
            ):
                expected = build_client_realm_emoji_events(data)
            self.assertEqual(orjson.dumps(actual), orjson.dumps(expected))
            modern, legacy = actual
            self.assertNotIn("realm_emoji", modern)
            self.assertIs(modern["emoji"], row)
            self.assertIs(legacy["realm_emoji"], rows)
            self.assertIs(event["realm_emoji"], rows)
        with self.assertRaisesRegex(KeyError, "realm_emoji"):
            build_client_realm_emoji_events({"type": "realm_emoji"})

    def test_prepared_presence_client_events_preserve_wire_order_and_nested_payloads(self) -> None:
        legacy: dict[str, object] = {"website": {"status": "active"}}
        modern: dict[str, object] = {"active_timestamp": 12, "idle_timestamp": 13}
        event: dict[str, object] = {
            "user_id": 2,
            "server_timestamp": 19.25,
            "email": "user@example.test",
            "legacy_presence": legacy,
            "modern_presence": modern,
        }
        inputs: tuple[Mapping[str, object], ...] = (event, MappingProxyType(event))
        for data in inputs:
            actual = build_client_presence_events(data)
            with mock.patch.object(native_presence, "_build_prepared_client_presence_events", None):
                expected = build_client_presence_events(data)
            self.assertEqual(orjson.dumps(actual), orjson.dumps(expected))
            slim, full, current = actual
            self.assertNotIn("email", slim)
            self.assertEqual(full["email"], "user@example.test")
            self.assertIs(slim["presence"], legacy)
            self.assertIs(full["presence"], legacy)
            self.assertIs(current["presences"]["2"], modern)

    def get_client_descriptor(self) -> ClientDescriptor:
        hamlet = self.example_user("hamlet")
        realm = hamlet.realm
        queue_data = dict(
            all_public_streams=False,
            apply_markdown=False,
            client_gravatar=True,
            client_type_name="website",
            event_types=None,
            last_connection_time=time.time(),
            queue_timeout=0,
            realm_id=realm.id,
            user_profile_id=hamlet.id,
        )

        client = allocate_client_descriptor(queue_data)
        return client

    def verify_to_dict_end_to_end(self, client: ClientDescriptor) -> None:
        client_dict = client.to_dict()
        new_client = ClientDescriptor.from_dict(client_dict)
        self.assertEqual(client.to_dict(), new_client.to_dict())

        client_dict = client.to_dict()
        del client_dict["event_queue"]["newest_pruned_id"]
        new_client = ClientDescriptor.from_dict(client_dict)
        self.assertEqual(client_dict, new_client.to_dict())

    def test_one_event(self) -> None:
        client = self.get_client_descriptor()
        queue = client.event_queue
        in_dict = dict(
            type="arbitrary",
            x="foo",
            y=42,
            z=False,
            timestamp="1",
        )
        out_dict = dict(
            id=0,
            **in_dict,
        )
        queue.push(in_dict)
        self.assertFalse(queue.empty())
        self.verify_to_dict_end_to_end(client)
        self.assertEqual(queue.contents(), [out_dict])
        self.verify_to_dict_end_to_end(client)

    def test_default_rust_classification_keeps_queue_contract(self) -> None:
        backend = native_event_queue._classification_backend
        if backend is None:
            self.skipTest("No prepared event classification ABI")
        self.assertIsNone(native_event_queue._backend)
        kind = "unknown-" + chr(0xD800)
        ordinary = {"type": kind}
        flag = {
            "type": "update_message_flags",
            "all": False,
            "flag": "read",
            "operation": "add",
            "messages": [1],
        }
        flags = [flag, dict(flag, all=True), dict(flag, all=1), dict(flag, flag=chr(0xD800))]
        self.assertIsNone(backend.classify_queued_event(flags[2]))
        self.assertIsNone(backend.classify_queued_event(flags[3]))
        with mock.patch.object(native_event_queue, "_classification_backend", None):
            expected = [compute_full_event_type(event) for event in flags]
        with mock.patch.object(
            backend, "classify_queued_event", wraps=backend.classify_queued_event
        ) as witness:
            self.assertIs(compute_full_event_type(ordinary), kind)
            self.assertEqual([compute_full_event_type(event) for event in flags], expected)
            with self.assertRaisesRegex(KeyError, "operation"):
                compute_full_event_type(
                    {"type": "update_message_flags", "all": True, "flag": "read"}
                )
            self.assertEqual(witness.call_count, 6)
            queue = self.get_client_descriptor().event_queue
            queue.push(dict(flag, messages=[1], timestamp=2))
            queue.push(dict(flag, messages=[2], timestamp=4))
            self.assertEqual(
                queue.contents(),
                [dict(flag, id=1, messages=[1, 2], timestamp=4)],
            )

    def test_default_rust_fold_preserves_alias_and_timestamp(self) -> None:
        backend = native_event_queue._fold_backend
        if backend is None:
            self.skipTest("No prepared event fold ABI")
        self.assertIsNone(native_event_queue._backend)
        event = {
            "type": "update_message_flags",
            "all": False,
            "flag": "read",
            "operation": "add",
            "messages": [1],
            "timestamp": 7,
        }

        queue = self.get_client_descriptor().event_queue
        queue.push(event)
        previous = queue.virtual_events["flags/add/read"]
        ids = previous["messages"]
        next_event = {key: value for key, value in event.items() if key != "timestamp"}
        with mock.patch.object(
            backend, "fold_queued_flag_event", wraps=backend.fold_queued_flag_event
        ) as witness:
            queue.push(dict(next_event, messages=[2, 1]))
            witness.assert_called_once()
        self.assertIs(previous, queue.virtual_events["flags/add/read"])
        self.assertIs(previous["messages"], ids)
        self.assertEqual(previous["messages"], [1, 2, 1])
        self.assertEqual((previous["id"], previous["timestamp"]), (1, 7))
        self.assertEqual(event["messages"], [1])

        before = dict(previous)
        self.assertFalse(native_event_queue.fold_flag_event(previous, {"id": 2, "messages": (4,)}))
        self.assertEqual(previous, before)

    def test_default_rust_merge_preserves_queue_order_and_object_identity(self) -> None:
        backend = native_event_queue._merge_backend
        if backend is None:
            self.skipTest("No prepared event merge ABI")
        self.assertIsNone(native_event_queue._backend)

        queue = self.get_client_descriptor().event_queue
        early = {"id": 1, "type": "heartbeat"}
        real = {"id": 3, "type": "message", "internal_data": {"test": True}}
        overwritten = {"id": 3, "type": "old"}
        latest = {"id": 3, "type": "latest"}
        queue.queue = deque([early, real])
        queue.virtual_events = {"older": overwritten, "newer": latest}
        with mock.patch.object(native_event_queue, "_merge_backend", None):
            expected = queue._merge_events()
        with mock.patch.object(
            backend, "merge_prepared_queued_events", wraps=backend.merge_prepared_queued_events
        ) as witness:
            actual = queue.contents(include_internal_data=True)
            witness.assert_called_once()
        self.assertEqual(actual, expected)
        self.assert_length(actual, 3)
        for item, original in zip(actual, (early, real, latest), strict=True):
            self.assertIs(item, original)
        self.assertEqual(queue.virtual_events, {})

        class CustomKey(str):
            __slots__ = ()

        self.assertIsNone(native_event_queue.merge(deque([early]), {CustomKey("k"): latest}))
        self.assertIsNone(native_event_queue.merge(deque([{"id": 2**80}]), {"k": latest}))

    def test_event_collapsing(self) -> None:
        client = self.get_client_descriptor()
        queue = client.event_queue

        """
        The update_message_flags events are special, because
        they can be collapsed together.  Given two umfe's, we:
            * use the latest timestamp
            * concatenate the messages
        """

        def umfe(timestamp: int, messages: list[int]) -> dict[str, Any]:
            return dict(
                type="update_message_flags",
                operation="add",
                flag="read",
                all=False,
                timestamp=timestamp,
                messages=messages,
            )

        events = [
            umfe(timestamp=1, messages=[101]),
            umfe(timestamp=2, messages=[201, 202]),
            dict(type="unknown"),
            umfe(timestamp=3, messages=[301, 302, 303]),
            umfe(timestamp=4, messages=[401, 402, 403, 404]),
        ]

        for event in events:
            queue.push(event)

        self.verify_to_dict_end_to_end(client)

        self.assertEqual(
            queue.contents(),
            [
                dict(id=2, type="unknown"),
                dict(
                    id=4,
                    type="update_message_flags",
                    operation="add",
                    flag="read",
                    all=False,
                    timestamp=4,
                    messages=[101, 201, 202, 301, 302, 303, 401, 402, 403, 404],
                ),
            ],
        )

        """
        Note that calling queue.contents() has the side
        effect that we will no longer be able to collapse
        the previous events, so the next event will just
        get added to the queue, rather than collapsed.
        """
        queue.push(
            umfe(timestamp=5, messages=[501, 502, 503, 504, 505]),
        )
        self.assertEqual(
            queue.contents(),
            [
                dict(id=2, type="unknown"),
                dict(
                    id=4,
                    type="update_message_flags",
                    operation="add",
                    flag="read",
                    all=False,
                    timestamp=4,
                    messages=[101, 201, 202, 301, 302, 303, 401, 402, 403, 404],
                ),
                dict(
                    id=5,
                    type="update_message_flags",
                    operation="add",
                    flag="read",
                    all=False,
                    timestamp=5,
                    messages=[501, 502, 503, 504, 505],
                ),
            ],
        )

    def test_flag_add_collapsing(self) -> None:
        client = self.get_client_descriptor()
        queue = client.event_queue
        queue.push(
            {
                "type": "update_message_flags",
                "flag": "read",
                "operation": "add",
                "all": False,
                "messages": [1, 2, 3, 4],
                "timestamp": "1",
            }
        )
        self.verify_to_dict_end_to_end(client)
        queue.push(
            {
                "type": "update_message_flags",
                "flag": "read",
                "all": False,
                "operation": "add",
                "messages": [5, 6],
                "timestamp": "1",
            }
        )
        self.verify_to_dict_end_to_end(client)
        self.assertEqual(
            queue.contents(),
            [
                {
                    "id": 1,
                    "type": "update_message_flags",
                    "all": False,
                    "flag": "read",
                    "operation": "add",
                    "messages": [1, 2, 3, 4, 5, 6],
                    "timestamp": "1",
                }
            ],
        )
        self.verify_to_dict_end_to_end(client)

    def test_flag_remove_collapsing(self) -> None:
        client = self.get_client_descriptor()
        queue = client.event_queue
        queue.push(
            {
                "type": "update_message_flags",
                "flag": "collapsed",
                "operation": "remove",
                "all": False,
                "messages": [1, 2, 3, 4],
                "timestamp": "1",
            }
        )
        self.verify_to_dict_end_to_end(client)
        queue.push(
            {
                "type": "update_message_flags",
                "flag": "collapsed",
                "all": False,
                "operation": "remove",
                "messages": [5, 6],
                "timestamp": "1",
            }
        )
        self.verify_to_dict_end_to_end(client)
        self.assertEqual(
            queue.contents(),
            [
                {
                    "id": 1,
                    "type": "update_message_flags",
                    "all": False,
                    "flag": "collapsed",
                    "operation": "remove",
                    "messages": [1, 2, 3, 4, 5, 6],
                    "timestamp": "1",
                }
            ],
        )
        self.verify_to_dict_end_to_end(client)

    def test_collapse_event(self) -> None:
        """
        This mostly focuses on the internals of
        how we store "virtual_events" that we
        can collapse if subsequent events are
        of the same form.  See the code in
        EventQueue.push for more context.
        """

        event = dict(
            id=0,
            type="update_message_flags",
            operation="add",
            flag="read",
            all=False,
            timestamp=1,
            messages=[101],
        )

        client = self.get_client_descriptor()
        queue = client.event_queue
        queue.push(event)
        # Verify the event is stored as a virtual event
        self.assertEqual(queue.virtual_events, {"flags/add/read": event})
        # And we can reconstruct newest_pruned_id etc.
        self.verify_to_dict_end_to_end(client)

        queue.push({"type": "unknown", "timestamp": "1"})
        self.assertEqual(list(queue.queue), [{"id": 1, "type": "unknown", "timestamp": "1"}])
        self.assertEqual(queue.virtual_events, {"flags/add/read": event})
        # And we can still reconstruct newest_pruned_id etc. correctly
        self.verify_to_dict_end_to_end(client)

        # Verify virtual events are converted to real events by .contents()
        self.assertEqual(
            queue.contents(),
            [
                event,
                {"id": 1, "type": "unknown", "timestamp": "1"},
            ],
        )

        # And now verify to_dict after pruning
        queue.prune(0)
        self.verify_to_dict_end_to_end(client)

        queue.prune(1)
        self.verify_to_dict_end_to_end(client)


class OfflineEventQueueTest(ZulipTestCase):
    """Tests for the offline marking mechanism for long-lived event queues."""

    NOW = time.time()
    LONG_LIVED_EVENT_QUEUE_TIMEOUT_SECS = EVENT_QUEUE_OFFLINE_TIMEOUT_SECS + 10 * 60 * 60

    def allocate_queue(
        self,
        user: UserProfile,
        queue_timeout: int | str | None,
    ) -> ClientDescriptor:
        queue_data: dict[str, Any] = dict(
            all_public_streams=False,
            apply_markdown=True,
            client_gravatar=True,
            client_type_name="ZulipFlutter",
            event_types=["message"],
            last_connection_time=time.time(),
            queue_timeout=queue_timeout,
            realm_id=user.realm.id,
            user_profile_id=user.id,
        )
        return allocate_client_descriptor(queue_data)

    @time_machine.travel(NOW, tick=False)
    def test_should_mark_offline(self) -> None:
        hamlet = self.example_user("hamlet")
        client = self.allocate_queue(hamlet, queue_timeout=self.LONG_LIVED_EVENT_QUEUE_TIMEOUT_SECS)
        now = time.time()

        # A connected handler should not be marked offline.
        with mock.patch("tornado.ioloop.IOLoop.current"):
            client.connect_handler(999, "test client")
            self.assertFalse(client.should_mark_offline(now))
            client.disconnect_handler()

        # Already offline queues should not be re-marked.
        client.offline = True
        self.assertFalse(client.should_mark_offline(now))
        client.offline = False

        # An idle queue past the threshold should be marked offline.
        client.last_connection_time = now - EVENT_QUEUE_OFFLINE_TIMEOUT_SECS - 1
        self.assertTrue(client.should_mark_offline(now))

        # Not idle long enough.
        client.last_connection_time = now - EVENT_QUEUE_OFFLINE_TIMEOUT_SECS + 1
        self.assertFalse(client.should_mark_offline(now))

    def test_mark_clients_offline_fires_missedmessage_hook(self) -> None:
        hamlet = self.example_user("hamlet")
        client = self.allocate_queue(hamlet, queue_timeout=self.LONG_LIVED_EVENT_QUEUE_TIMEOUT_SECS)
        self.assertFalse(client.offline)

        iago = self.example_user("iago")
        self.send_personal_message(iago, hamlet)

        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            mark_clients_offline({client.event_queue.id}, {hamlet.id})
            mock_enqueue.assert_called_once()

        self.assertTrue(client.offline)

    def test_missedmessage_hook_skips_offline_queue(self) -> None:
        hamlet = self.example_user("hamlet")
        client = self.allocate_queue(hamlet, queue_timeout=self.LONG_LIVED_EVENT_QUEUE_TIMEOUT_SECS)
        client.offline = True

        iago = self.example_user("iago")
        self.send_personal_message(iago, hamlet)

        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            missedmessage_hook(hamlet.id, client, True)
            mock_enqueue.assert_not_called()

    def test_last_client_for_user_with_multiple_queues(self) -> None:
        hamlet = self.example_user("hamlet")
        client1 = self.allocate_queue(
            hamlet, queue_timeout=self.LONG_LIVED_EVENT_QUEUE_TIMEOUT_SECS
        )
        client2 = self.allocate_queue(
            hamlet, queue_timeout=self.LONG_LIVED_EVENT_QUEUE_TIMEOUT_SECS
        )

        iago = self.example_user("iago")
        self.send_personal_message(iago, hamlet)

        # Marking only client1 offline: client2 is still active, so
        # last_client_for_user is False and missedmessage_hook
        # short-circuits without sending notifications.
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            mark_clients_offline({client1.event_queue.id}, {hamlet.id})
            mock_enqueue.assert_not_called()

        self.assertTrue(client1.offline)
        self.assertFalse(client2.offline)

        # Now mark client2 offline too: no active queues remain, so
        # last_client_for_user is True and notifications are sent.
        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            mark_clients_offline({client2.event_queue.id}, {hamlet.id})
            mock_enqueue.assert_called_once()

    def test_receiver_is_off_zulip_with_offline_queue(self) -> None:
        hamlet = self.example_user("hamlet")
        client = self.allocate_queue(hamlet, queue_timeout=self.LONG_LIVED_EVENT_QUEUE_TIMEOUT_SECS)

        # With an active queue, user is not "off Zulip".
        self.assertFalse(receiver_is_off_zulip(hamlet.id))

        # After marking offline, user should be "off Zulip".
        client.offline = True
        self.assertTrue(receiver_is_off_zulip(hamlet.id))

    @time_machine.travel(NOW, tick=False)
    def test_gc_event_queues(self) -> None:
        hamlet = self.example_user("hamlet")
        add_client_gc_hook(missedmessage_hook)

        # A queue that will expire after DEFAULT_EVENT_QUEUE_TIMEOUT_SECS.
        client = self.allocate_queue(hamlet, queue_timeout=DEFAULT_EVENT_QUEUE_TIMEOUT_SECS)
        # A longer-lived queue that should be marked offline but not removed.
        long_lived_client = self.allocate_queue(
            hamlet, queue_timeout=self.LONG_LIVED_EVENT_QUEUE_TIMEOUT_SECS
        )

        iago = self.example_user("iago")
        self.send_personal_message(iago, hamlet)

        queue_id = client.event_queue.id
        long_lived_queue_id = long_lived_client.event_queue.id
        self.assertIn(queue_id, clients)
        self.assertIn(long_lived_queue_id, clients)

        # Set both queues idle past the EVENT_QUEUE_OFFLINE_TIMEOUT_SECS.
        last_connection_time = time.time() - EVENT_QUEUE_OFFLINE_TIMEOUT_SECS - 1
        client.last_connection_time = last_connection_time
        long_lived_client.last_connection_time = last_connection_time

        with mock.patch("zerver.tornado.event_queue.maybe_enqueue_notifications") as mock_enqueue:
            gc_event_queues(port=9993)

            # The queue with default timeout is removed.
            # The long-lived queue still exist but marked offline.
            self.assertNotIn(queue_id, clients)
            self.assertIn(long_lived_queue_id, clients)
            self.assertTrue(long_lived_client.offline)

            # missedmessage_hook is called twice: once for the
            # expired queue (via gc_hooks) and once for the
            # long-lived queue (via mark_clients_offline).
            # But maybe_enqueue_notifications only fires once.
            # For the expired queue, the long-lived queue is still active so
            # last_client_for_user is False and it short-circuits.
            mock_enqueue.assert_called_once()

    def test_idle_queue_timeout_resolution(self) -> None:
        hamlet = self.example_user("hamlet")

        # None resolves to the default timeout.
        client = self.allocate_queue(hamlet, queue_timeout=None)
        self.assertEqual(client.queue_timeout, DEFAULT_EVENT_QUEUE_TIMEOUT_SECS)

        # "mobile" resolves to the mobile timeout.
        client = self.allocate_queue(hamlet, queue_timeout="mobile")
        self.assertEqual(client.queue_timeout, MOBILE_EVENT_QUEUE_TIMEOUT_SECS)

        # Explicit integer is used as-is.
        client = self.allocate_queue(hamlet, queue_timeout=3600)
        self.assertEqual(client.queue_timeout, 3600)

        # Values above the max are capped.
        client = self.allocate_queue(hamlet, queue_timeout=MAX_QUEUE_TIMEOUT_SECS + 1000)
        self.assertEqual(client.queue_timeout, MAX_QUEUE_TIMEOUT_SECS)

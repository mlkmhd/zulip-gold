# ruff: noqa: INP001
"""Replay scheduled delivery in an owner-private Django test fixture."""

import argparse
import json
import os
import subprocess
import sys
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from datetime import timedelta
from pathlib import Path
from statistics import median
from time import perf_counter
from typing import Any
from unittest.mock import patch
from urllib.parse import urlsplit
from uuid import uuid4

import django
import pika
from check_message_send import cache_environment
from check_scheduled_message_workflow import shared_cache
from check_user_activity_worker import worker_process
from django.conf import settings
from django.core.management.base import CommandError
from django.db import connection
from django.test import override_settings
from django.utils.timezone import now
from read_proxy_fixture import (
    validate_fixture,
    validate_local_root,
    verify_private_database,
    wait_until,
)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", required=True, type=Path)
    parser.add_argument("--worker", required=True, type=Path)
    parser.add_argument("--memcached", required=True, type=Path)
    args = parser.parse_args()
    root = args.fixture_root.resolve(strict=True)
    validate_local_root(root)
    validate_fixture(root)
    django.setup()
    verify_private_database()

    from zerver.actions.message_send import (
        check_send_private_message,
        check_send_stream_message_by_id,
    )
    from zerver.actions.reminders import schedule_reminder_for_message
    from zerver.actions.scheduled_messages import check_schedule_message
    from zerver.lib.cache import cache_get, to_dict_cache_key_id
    from zerver.lib.create_user import create_user
    from zerver.lib.message import access_message
    from zerver.lib.streams import create_stream_if_needed
    from zerver.lib.upload import upload_message_attachment
    from zerver.management.commands.deliver_scheduled_messages import Command
    from zerver.models import (
        Attachment,
        Message,
        NamedUserGroup,
        ScheduledMessage,
        Stream,
        Subscription,
        UserMessage,
        UserProfile,
        UserTopic,
    )
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups
    from zerver.models.users import get_system_bot

    url = os.environ["ZULIP_RUST_AMQP_URL"]
    address = urlsplit(url)
    if (
        address.scheme != "amqp"
        or address.hostname != "127.0.0.1"
        or address.path
        in (
            "",
            "/",
            "/%2f",
            "/%2F",
        )
    ):
        raise RuntimeError("an explicit disposable loopback vhost is required")
    ds = connection.settings_dict
    assert not ScheduledMessage.objects.filter(
        delivered=False, failed=False, scheduled_timestamp__lte=now()
    ).exists()
    sender = UserProfile.objects.get(realm__string_id="zulip", delivery_email="hamlet@zulip.com")
    peer = UserProfile.objects.get(realm=sender.realm, delivery_email="cordelia@zulip.com")
    program = args.worker.resolve(strict=True)
    queue_name = "notify_tornado"

    def schedule(
        content: str,
        *,
        read: bool,
        delay: timedelta = timedelta(seconds=0),
        stream: Stream | None = None,
    ) -> ScheduledMessage:
        job_id = check_schedule_message(
            sender,
            get_client("website"),
            "private" if stream is None else "stream",
            [peer.id] if stream is None else [stream.id],
            None if stream is None else "Delivery planning",
            content,
            now() + delay,
            read_by_sender=read,
            skip_events=True,
        )
        return ScheduledMessage.objects.get(id=job_id)

    def new_channel(*, invite_only: bool = False, is_web_public: bool = False) -> Stream:
        everyone = NamedUserGroup.objects.get(
            realm=sender.realm, name=SystemGroups.EVERYONE, is_system_group=True
        )
        stream, created = create_stream_if_needed(
            sender.realm,
            f"Scheduled replay {uuid4().hex[:8]}",
            invite_only=invite_only,
            is_web_public=is_web_public,
            can_send_message_group=everyone,
        )
        assert created
        recipient_id = stream.recipient_id
        assert recipient_id is not None
        Subscription.objects.bulk_create(
            [
                Subscription(user_profile=user, recipient_id=recipient_id, is_user_active=True)
                for user in [sender, peer]
            ]
        )
        return stream

    @contextmanager
    def reject_delivery(job: ScheduledMessage) -> Iterator[None]:
        with connection.cursor() as cursor:
            cursor.execute(
                """
                ALTER TABLE zulip.zerver_scheduledmessage
                ADD CONSTRAINT fixture_delivery_failure CHECK (id <> %s OR NOT delivered)
                """,
                [job.id],
            )
        try:
            yield
        finally:
            with connection.cursor() as cursor:
                cursor.execute(
                    """
                    ALTER TABLE zulip.zerver_scheduledmessage
                    DROP CONSTRAINT fixture_delivery_failure
                    """
                )

    with (
        tempfile.TemporaryDirectory(prefix="delivery-cache-", dir=root) as tmp,
        shared_cache(Path(tmp), args.memcached),
        pika.BlockingConnection(pika.URLParameters(url)) as broker,
    ):
        channel = broker.channel()
        queue = channel.queue_declare(queue_name, durable=True).method
        assert queue.message_count == queue.consumer_count == 0
        env = {
            **os.environ,
            **cache_environment(root),
            "ZULIP_RUST_NOTIFICATION_BOT": settings.NOTIFICATION_BOT,
            "ZULIP_RUST_REMINDER_NOTE_LIMIT": str(settings.MAX_REMINDER_NOTE_LENGTH),
            "ZULIP_RUST_DATABASE_URL": (
                f"host={ds['HOST']} port={ds['PORT'] or 5432} dbname={ds['NAME']} user={ds['USER']}"
            ),
        }

        def announcements() -> list[dict[str, Any]]:
            received: list[dict[str, Any]] = []
            while True:
                delivery, _, body = channel.basic_get(queue_name, auto_ack=True)
                if delivery is None:
                    return received
                assert body is not None
                received.append(json.loads(body))

        def state(job: ScheduledMessage) -> tuple[str, str, bool, dict[int, int]]:
            job.refresh_from_db()
            assert job.delivered and not job.failed
            assert job.delivered_message_id is not None
            message = access_message(sender, job.delivered_message_id, is_modifying_message=False)
            assert message.rendered_content is not None
            assert (
                message.sender_id == sender.id
                and message.sending_client_id == job.sending_client_id
                and message.recipient_id == job.recipient_id
                and message.subject == job.subject
            )
            return (
                message.content,
                message.rendered_content,
                message.has_link,
                dict(
                    UserMessage.objects.filter(message=message).values_list(
                        "user_profile_id", "flags"
                    )
                ),
            )

        def native_status(*, bot_emails: str | None = None) -> int:
            worker_env = (
                env
                if bot_emails is None
                else {
                    **env,
                    "ZULIP_RUST_CROSS_REALM_BOT_EMAILS": bot_emails,
                }
            )
            return subprocess.run([program], env=worker_env, timeout=20, check=False).returncode

        def benchmark(
            name: str,
            body: str,
            streams: tuple[Stream | None, Stream | None] = (None, None),
        ) -> None:
            reference_times = []
            rust_times = []
            with patch.dict(os.environ, env):
                dispatcher = Command()
                for _ in range(5):
                    reference = schedule(body, read=True, stream=streams[0])
                    started = perf_counter()
                    assert dispatcher.deliver_one(None)
                    reference_times.append(perf_counter() - started)
                    candidate = schedule(body, read=True, stream=streams[1])
                    started = perf_counter()
                    assert dispatcher.deliver_one(program)
                    rust_times.append(perf_counter() - started)
                    assert state(reference) == state(candidate)
                    assert len(announcements()) == 2
            print(
                f"Median {name} delivery over five jobs: Django {median(reference_times) * 1000:.2f} ms, "
                f"Rust subprocess {median(rust_times) * 1000:.2f} ms."
            )

        content = "A scheduled message from the replay."
        reference = schedule(content, read=True)
        assert Command().deliver_one(None)
        expected = state(reference)
        assert announcements() == []

        unsupported = schedule("Read [the handbook](/help/).", read=False)
        candidate = schedule(content, read=True)
        future = schedule("This message stays scheduled.", read=False, delay=timedelta(days=1))
        assert native_status() == 4
        assert not ScheduledMessage.objects.get(id=candidate.id).delivered
        assert announcements() == []

        # Exercise the management command's compatibility dispatch using the
        # same environment as the worker selected by Supervisor.
        with patch.dict(os.environ, env):
            assert Command().deliver_one(program)
            assert state(unsupported)[0] == unsupported.content
            assert Command().deliver_one(program)

        assert state(candidate) == expected
        delivered_id = candidate.delivered_message_id
        assert delivered_id is not None
        assert cache_get(to_dict_cache_key_id(delivered_id)) is not None
        message, removal = announcements()
        event = message["event"]
        users = message["users"]
        assert isinstance(event, dict) and isinstance(users, list)
        assert event["type"] == "message"
        assert event["message"] == delivered_id
        assert {user["id"] for user in users} == {sender.id, peer.id}
        assert removal == {
            "event": {
                "type": "scheduled_messages",
                "op": "remove",
                "scheduled_message_id": candidate.id,
            },
            "users": [sender.id],
        }
        assert native_status() == 3
        assert not ScheduledMessage.objects.get(id=future.id).delivered
        assert announcements() == []

        concurrent = schedule("Scheduled delivery with two workers.", read=False)
        messages = Message.objects.filter(
            realm_id=sender.realm_id, sender=sender, content=concurrent.content
        )
        message_count = messages.count()
        receipts = UserMessage.objects.filter(user_profile__in=[sender, peer])
        receipt_count = receipts.count()
        with reject_delivery(concurrent), patch.dict(os.environ, env):
            try:
                Command().deliver_one(program)
            except CommandError as error:
                assert str(error) == "Rust scheduled worker exited with status 1"
            else:
                raise AssertionError("an unexpected Rust exit must not trigger Django delivery")
        concurrent.refresh_from_db()
        assert not concurrent.delivered and not concurrent.failed
        assert messages.count() == message_count
        assert receipts.count() == receipt_count
        assert announcements() == []

        with (
            subprocess.Popen([program], env=env) as first,
            subprocess.Popen([program], env=env) as second,
        ):
            assert sorted((first.wait(timeout=20), second.wait(timeout=20))) == [0, 3]
        assert state(concurrent)[0] == concurrent.content
        assert messages.count() == message_count + 1
        assert len(announcements()) == 2
        benchmark("direct", content)

        formatted = [
            "**Important** and *urgent*, ~~obsolete~~.",
            "Use `a < b` here.",
            "First line.\nSecond line.\n\nNew paragraph.",
            "# Heading\n\n- First item\n- Second item",
            "نوشتهٔ **آزمایشی**، برای فردا.",
            "```text\nExample\n```",
            "> Keep this note.\n> For tomorrow.",
        ]

        def verify_format(
            body: str, stream: Stream | None = None, *, has_link: bool | None = None
        ) -> None:
            reference = schedule(body, read=True, stream=stream)
            assert Command().deliver_one(None)
            assert announcements() == []
            candidate = schedule(body, read=True, stream=stream)
            assert native_status() == 0, body
            expected = state(reference)
            assert state(candidate) == expected, body
            if has_link is not None:
                assert expected[2] == has_link
            message, removal = announcements()
            assert message["event"]["message"] == candidate.delivered_message_id
            assert message["event"]["message_dict"]["rendered_content"] == expected[1]
            assert {user["id"] for user in message["users"]} == {sender.id, peer.id}
            assert removal == {
                "event": {
                    "type": "scheduled_messages",
                    "op": "remove",
                    "scheduled_message_id": candidate.id,
                },
                "users": [sender.id],
            }

        for body in formatted:
            verify_format(body)
        benchmark("formatted direct", formatted[0])

        with override_settings(INLINE_URL_EMBED_PREVIEW=True):
            realm = sender.realm
            preview_setting = realm.inline_url_embed_preview
            try:
                realm.inline_url_embed_preview = False
                realm.save(update_fields=["inline_url_embed_preview"])
                verify_format(
                    "[Guide](https://example.test/guide?chapter=1&section=2)", has_link=True
                )
                verify_format("Write to scheduled@example.com.", has_link=True)
                verify_format(f"Read this, @_**{peer.full_name}|{peer.id}**.", has_link=False)
                verify_format(
                    "[This channel](#narrow/channel/1-general)",
                    stream=new_channel(),
                    has_link=True,
                )
                watched_link = schedule("[Guide](https://example.test/guide)", read=False)
                realm.inline_url_embed_preview = True
                realm.save(update_fields=["inline_url_embed_preview"])
                assert native_status() == 4
                assert not ScheduledMessage.objects.get(id=watched_link.id).delivered
                assert announcements() == []
                realm.inline_url_embed_preview = False
                realm.save(update_fields=["inline_url_embed_preview"])
                assert native_status() == 0
                delivered_link = ScheduledMessage.objects.get(id=watched_link.id)
                assert delivered_link.delivered_message_id is not None
                link_message = access_message(
                    sender, delivered_link.delivered_message_id, is_modifying_message=False
                )
                assert link_message.has_link
                assert len(announcements()) == 2
            finally:
                realm.inline_url_embed_preview = preview_setting
                realm.save(update_fields=["inline_url_embed_preview"])

        with override_settings(LOCAL_UPLOADS_DIR=str(Path(tmp) / "documents")):
            for stream in (None, new_channel()):
                upload, _ = upload_message_attachment(
                    "notes.txt", "text/plain", b"private scheduled document fixture", sender
                )
                attachment = Attachment.objects.get(path_id=upload.removeprefix("/user_uploads/"))
                body = f"Read the [notes]({upload})."
                candidate = schedule(body, read=True, stream=stream)
                assert candidate.has_attachment
                with reject_delivery(candidate):
                    assert native_status() == 1
                assert not attachment.messages.exists()
                assert announcements() == []
                assert native_status() == 0
                document_state = state(candidate)
                assert candidate.delivered_message_id is not None
                message_id = candidate.delivered_message_id
                assert access_message(sender, message_id, is_modifying_message=False).has_attachment
                attachment.refresh_from_db()
                assert attachment.is_realm_public is (stream is not None)
                assert attachment.is_web_public is False
                assert list(attachment.messages.values_list("id", flat=True)) == [message_id]
                claim_event, message_event, remove_event = announcements()
                assert claim_event == {
                    "event": {
                        "type": "attachment",
                        "op": "update",
                        "attachment": attachment.to_dict(),
                        "upload_space_used": sender.realm.currently_used_upload_space_bytes(),
                    },
                    "users": [sender.id],
                }
                assert message_event["event"]["message"] == message_id
                assert remove_event["event"]["scheduled_message_id"] == candidate.id
                reference = schedule(body, read=True, stream=stream)
                assert Command().deliver_one(None)
                assert state(reference) == document_state
                assert reference.delivered_message_id is not None
                reference_message = access_message(
                    sender, reference.delivered_message_id, is_modifying_message=False
                )
                assert reference_message.has_attachment
                assert announcements() == []

            upload, _ = upload_message_attachment(
                "private.txt", "text/plain", b"another user's private document fixture", peer
            )
            private_file = Attachment.objects.get(path_id=upload.removeprefix("/user_uploads/"))
            forbidden_document = schedule(f"Read the [notes]({upload}).", read=True)
            assert native_status() == 4
            forbidden_document.refresh_from_db()
            assert forbidden_document.delivered is False
            assert not private_file.messages.exists()
            assert announcements() == []
            assert Command().deliver_one(None)
            assert not private_file.messages.exists()
            assert announcements() == []

        mentioned = schedule(f"Read this, @**{peer.full_name}|{peer.id}**.", read=True)
        assert native_status() == 4
        mentioned.refresh_from_db()
        assert not mentioned.delivered and not mentioned.failed
        assert announcements() == []
        with patch.dict(os.environ, env):
            assert Command().deliver_one(program)
        mentioned = ScheduledMessage.objects.get(id=mentioned.id)
        assert mentioned.delivered and mentioned.delivered_message_id is not None
        assert UserMessage.objects.get(
            user_profile=peer, message_id=mentioned.delivered_message_id
        ).flags.mentioned
        assert announcements() == []

        reference_stream, rust_stream = new_channel(), new_channel()
        original_follow_policy = sender.automatically_follow_topics_policy
        UserProfile.objects.filter(id=sender.id).update(
            automatically_follow_topics_policy=UserProfile.AUTOMATICALLY_CHANGE_VISIBILITY_POLICY_ON_SEND
        )
        try:
            reference = schedule(content, read=False, stream=reference_stream)
            candidate = schedule(content, read=False, stream=rust_stream)
            with patch("zerver.tornado.django_api.queue_json_publish_rollback_unsafe") as publish:
                assert Command().deliver_one(None)
            reference_events = [call.args[1] for call in publish.call_args_list]
            with reject_delivery(candidate):
                assert native_status() == 1
            candidate.refresh_from_db()
            rust_stream.refresh_from_db()
            assert not candidate.delivered and not candidate.failed
            assert rust_stream.first_message_id is None
            assert rust_stream.recipient_id is not None
            assert not Message.objects.filter(
                realm_id=rust_stream.realm_id, recipient_id=rust_stream.recipient_id
            ).exists()
            assert not UserTopic.objects.filter(user_profile=sender, stream=rust_stream).exists()
            assert announcements() == []
            assert native_status() == 0
        finally:
            UserProfile.objects.filter(id=sender.id).update(
                automatically_follow_topics_policy=original_follow_policy
            )
        rust_events = announcements()
        assert state(candidate) == state(reference)
        assert (
            [item["event"]["type"] for item in rust_events]
            == [item["event"]["type"] for item in reference_events]
            == ["muted_topics", "user_topic", "message", "scheduled_messages"]
        )
        for job, stream, events in [
            (reference, reference_stream, reference_events),
            (candidate, rust_stream, rust_events),
        ]:
            muted, follow, message, removal = events
            stream.refresh_from_db()
            assert stream.first_message_id == job.delivered_message_id
            assert (
                UserTopic.objects.get(
                    user_profile=sender, stream=stream, topic_name=job.subject
                ).visibility_policy
                == UserTopic.VisibilityPolicy.FOLLOWED
            )
            assert follow["event"]["stream_id"] == stream.id
            assert follow["event"]["topic_name"] == job.subject
            assert muted["users"] == [sender.id]
            assert follow["users"] == [sender.id]
            assert message["event"]["message"] == job.delivered_message_id
            assert message["event"]["stream_name"] == stream.name
            assert {user["id"] for user in message["users"]} == {sender.id, peer.id}
            assert removal["event"]["scheduled_message_id"] == job.id
            assert removal["users"] == [sender.id]
        assert rust_events[2]["users"] == reference_events[2]["users"]
        assert candidate.delivered_message_id is not None
        assert cache_get(to_dict_cache_key_id(candidate.delivered_message_id)) is not None

        benchmark("channel", content, (reference_stream, rust_stream))
        for body in formatted:
            verify_format(body, rust_stream)

        guest_observer = create_user(
            f"scheduled-guest-{uuid4().hex[:8]}@zulip.com",
            None,
            sender.realm,
            "Scheduled guest observer",
            role=UserProfile.ROLE_GUEST,
        )
        for invite_only, is_web_public in [(False, False), (True, False), (False, True)]:
            reference_channel, rust_channel = [
                new_channel(invite_only=invite_only, is_web_public=is_web_public) for _ in range(2)
            ]
            Stream.objects.filter(id__in=[reference_channel.id, rust_channel.id]).update(
                is_recently_active=False
            )
            text = "This will **reactivate** the channel."
            reference = schedule(text, read=True, stream=reference_channel)
            candidate = schedule(text, read=True, stream=rust_channel)
            with patch("zerver.tornado.django_api.queue_json_publish_rollback_unsafe") as publish:
                assert Command().deliver_one(None)
            reference_events = [call.args[1] for call in publish.call_args_list]
            assert [notice["event"]["type"] for notice in reference_events] == [
                "stream",
                "message",
                "scheduled_messages",
            ]
            if not invite_only and not is_web_public:
                with reject_delivery(candidate):
                    assert native_status() == 1
                candidate.refresh_from_db()
                rust_channel.refresh_from_db()
                assert not candidate.failed and not candidate.delivered
                assert not rust_channel.is_recently_active and rust_channel.first_message_id is None
                assert announcements() == []
                with (
                    subprocess.Popen([program], env=env) as first,
                    subprocess.Popen([program], env=env) as second,
                ):
                    assert sorted((first.wait(timeout=20), second.wait(timeout=20))) == [0, 3]
            else:
                assert native_status() == 0
            rust_channel.refresh_from_db()
            assert rust_channel.is_recently_active
            assert state(candidate) == state(reference)
            update, message, removal = announcements()
            assert update["event"] == {
                **reference_events[0]["event"],
                "stream_id": rust_channel.id,
                "name": rust_channel.name,
            }
            assert update["event"]["property"] == "is_recently_active"
            assert update["event"]["value"] is True
            assert set(update["users"]) == set(reference_events[0]["users"])
            assert (guest_observer.id in update["users"]) is is_web_public
            assert message["event"]["message"] == candidate.delivered_message_id
            assert {user["id"] for user in message["users"]} == {sender.id, peer.id}
            assert removal["event"]["scheduled_message_id"] == candidate.id
            assert removal["users"] == [sender.id]
            assert rust_channel.first_message_id == candidate.delivered_message_id

        private_stream = new_channel(invite_only=True)
        private_job = schedule(
            "Scheduled restricted channel message.", read=True, stream=private_stream
        )
        assert native_status() == 0
        assert state(private_job)[0] == private_job.content
        *_, private_message, private_removal = announcements()
        assert private_message["event"]["message"] == private_job.delivered_message_id
        assert private_message["event"]["invite_only"] is True
        assert "stream_name" not in private_message["event"]
        assert [user["id"] for user in private_message["users"]] == [sender.id, peer.id]
        assert private_removal["users"] == [sender.id]

        denied = schedule("Sending **permission** changed.", read=True, stream=rust_stream)
        nobody = NamedUserGroup.objects.get(
            realm=sender.realm, name=SystemGroups.NOBODY, is_system_group=True
        )
        Stream.objects.filter(id=rust_stream.id).update(
            can_send_message_group=nobody, is_recently_active=False
        )
        assert native_status() == 4
        denied.refresh_from_db()
        assert not denied.failed and not denied.delivered
        assert announcements() == []
        with patch.dict(os.environ, env):
            assert Command().deliver_one(program)
        denied = ScheduledMessage.objects.get(id=denied.id)
        assert denied.failed and not denied.delivered and denied.failure_message
        rust_stream.refresh_from_db()
        assert not rust_stream.is_recently_active
        assert not Message.objects.filter(
            realm_id=rust_stream.realm_id,
            recipient_id=rust_stream.recipient_id,
            content=denied.content,
        ).exists()
        assert native_status() == 3

        notifier = get_system_bot(settings.NOTIFICATION_BOT, sender.realm_id)
        website = get_client("website")

        def reminder(target: int, note: str) -> ScheduledMessage:
            job_id = schedule_reminder_for_message(
                sender, website, target, now() - timedelta(minutes=15), note
            )
            return ScheduledMessage.objects.get(id=job_id)

        def delivered_reminder(job: ScheduledMessage) -> Message:
            job.refresh_from_db()
            assert job.delivered and not job.failed
            assert job.delivered_message_id is not None
            message = access_message(sender, job.delivered_message_id, is_modifying_message=False)
            assert message.sender_id == notifier.id
            assert message.sending_client.name == "Internal"
            assert message.realm_id == sender.realm_id
            return message

        scenarios = (
            "edited DM",
            "private channel",
            "deleted message",
            "lost access",
            "formatted reminder",
        )
        reference_times = []
        rust_times = []
        for scenario in scenarios:
            original = "Original reminder target text."
            note = "Read this tomorrow."
            if scenario == "formatted reminder":
                original = "**نسخهٔ اولیه** را مرور کنید.\n\n> نکتهٔ آزمایشی"
                note = "با *تأکید* روی `جزئیات`"
            if scenario == "private channel":
                target = check_send_stream_message_by_id(
                    peer, website, private_stream.id, "Delivery planning", original
                )
            else:
                target = check_send_private_message(peer, website, sender, original)
            reference = reminder(target, note)
            candidate = reminder(target, note)
            quoted = original
            if scenario == "edited DM":
                quoted = "The target changed before delivery."
                Message.objects.filter(id=target).update(content=quoted)
            elif scenario == "deleted message":
                Message.objects.filter(id=target).delete()
            elif scenario == "lost access":
                UserMessage.objects.filter(message_id=target, user_profile=sender).delete()
                Message.objects.filter(id=target).update(content="This edit is no longer visible.")
            with patch("zerver.tornado.django_api.queue_json_publish_rollback_unsafe") as publish:
                started = perf_counter()
                assert Command().deliver_one(None)
                reference_time = perf_counter() - started
            reference_message = delivered_reminder(reference)
            assert quoted in reference_message.content
            assert note in reference_message.content
            assert announcements() == []
            if scenario == "lost access":
                assert native_status() == 4
                with patch.dict(os.environ, env):
                    assert Command().deliver_one(program)
                assert delivered_reminder(candidate).content == reference_message.content
                assert announcements() == []
                continue
            if scenario == "edited DM":
                sent = Message.objects.filter(
                    realm_id=reference_message.realm_id,
                    sender=notifier,
                    content=reference_message.content,
                )
                assert native_status(bot_emails="[]") == 4
                assert sent.count() == 1
                assert announcements() == []
                with reject_delivery(candidate):
                    assert native_status() == 1
                assert sent.count() == 1
                assert announcements() == []
            started = perf_counter()
            assert native_status() == 0, scenario
            rust_times.append(perf_counter() - started)
            reference_times.append(reference_time)
            actual = delivered_reminder(candidate)
            assert (
                actual.content,
                actual.rendered_content,
                actual.recipient_id,
                actual.has_link,
            ) == (
                reference_message.content,
                reference_message.rendered_content,
                reference_message.recipient_id,
                reference_message.has_link,
            )
            reference_flags = list(
                UserMessage.objects.filter(message=reference_message)
                .order_by("user_profile_id")
                .values_list("user_profile_id", "flags")
            )
            assert (
                list(
                    UserMessage.objects.filter(message=actual)
                    .order_by("user_profile_id")
                    .values_list("user_profile_id", "flags")
                )
                == reference_flags
            )
            message_event, remove_event = announcements()
            expected_message, expected_remove = [call.args[1] for call in publish.call_args_list]
            assert message_event["event"]["message"] == actual.id
            assert message_event["users"] == expected_message["users"]
            assert expected_remove["event"]["reminder_id"] == reference.id
            assert remove_event == {
                "event": {"type": "reminders", "op": "remove", "reminder_id": candidate.id},
                "users": [sender.id],
            }
            assert cache_get(to_dict_cache_key_id(actual.id)) is not None
        assert native_status() == 3
        print(
            f"Median reminder delivery over {len(rust_times)} scenarios: Django {median(reference_times) * 1000:.2f} ms, "
            f"Rust subprocess {median(rust_times) * 1000:.2f} ms."
        )

        django_once = [
            sys.executable,
            str(root / "manage.py"),
            "deliver_scheduled_messages",
            "--skip-checks",
            "--once",
        ]

        def watch_and_wait(jobs: list[ScheduledMessage]) -> float:
            ids = [job.id for job in jobs]
            remaining = ScheduledMessage.objects.filter(id__in=ids, delivered=False)
            started = perf_counter()
            with worker_process(program, env, "--watch", "--", *django_once):
                wait_until(lambda: not remaining.exists(), timeout=20)
                elapsed = perf_counter() - started
            return elapsed

        watch_content = (
            "Deliver the **first** scheduled message.",
            f"Notify @**{peer.full_name}|{peer.id}** about this message.",
            "Deliver the *last* scheduled message.",
        )
        reference_state = []
        for content in watch_content:
            reference = schedule(content, read=True)
            assert Command().deliver_one(None)
            reference_state.append(state(reference))

        mixed = [schedule(content, read=True) for content in watch_content]
        first_job, delegated_job, last_job = mixed
        watch_and_wait(mixed)
        assert [state(job) for job in mixed] == reference_state
        first_id = first_job.delivered_message_id
        delegated_id = delegated_job.delivered_message_id
        last_id = last_job.delivered_message_id
        assert first_id is not None and delegated_id is not None and last_id is not None
        assert first_id < delegated_id < last_id
        events = announcements()
        assert [notice["event"]["type"] for notice in events] == [
            "message",
            "scheduled_messages",
            "message",
            "scheduled_messages",
        ]
        assert [events[i]["event"]["message"] for i in (0, 2)] == [
            first_id,
            last_id,
        ]
        assert subprocess.run(django_once, env=env, timeout=15, check=False).returncode == 3

        count = 8
        one_shot_jobs = [schedule(f"Ordinary batch message {i}.", read=True) for i in range(count)]
        started = perf_counter()
        for _ in one_shot_jobs:
            assert native_status() == 0
        one_shot_elapsed = perf_counter() - started
        assert len(announcements()) == 2 * count
        watched_jobs = [schedule(f"Ordinary batch message {i}.", read=True) for i in range(count)]
        watched_elapsed = watch_and_wait(watched_jobs)
        assert [state(job) for job in watched_jobs] == [state(job) for job in one_shot_jobs]
        assert len(announcements()) == 2 * count
        rollback = schedule("Delivery returned to the Django scheduler.", read=True)
        assert Command().deliver_one(None)
        assert state(rollback)[0] == rollback.content
        assert native_status() == 3
        print(
            f"Rust scheduled batch of {count}: one-shot {one_shot_elapsed * 1000:.2f} ms, "
            f"watch {watched_elapsed * 1000:.2f} ms. A mixed batch also matched Django."
        )
    print(
        "Scheduled direct, channel, and reminder delivery matched Django, preserved event order, "
        "rechecked permissions, and delivered once with concurrent workers."
    )


if __name__ == "__main__":
    main()

# ruff: noqa: INP001
"""Rehearse reversible message deletion and notification order through TLS."""

from __future__ import annotations

import json
from datetime import timedelta
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING

from check_draft_workflow import Actor, Events
from django.conf import settings
from django.utils.timezone import now
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import Message, Recipient, Stream

MAP = "message-delete-write-map.conf"
ROUTES = "message-read-one-routes.conf"
CONFIG = "ZULIP_RUST_MESSAGE_DELETE_MOBILE_SHARDS"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
OK = {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.message import access_message
    from zerver.lib.queue import mobile_notifications_queue_name
    from zerver.lib.retention import restore_data_from_archive
    from zerver.lib.streams import create_stream_if_needed
    from zerver.lib.user_groups import get_system_user_group_by_name
    from zerver.models import (
        ArchivedAttachment,
        ArchivedMessage,
        ArchivedReaction,
        ArchivedSubMessage,
        ArchivedUserMessage,
        ArchiveTransaction,
        Attachment,
        Device,
        Message,
        Reaction,
        Recipient,
        SubMessage,
        Subscription,
        UserMessage,
    )
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups
    from zerver.models.recipients import (
        get_direct_message_group,
        get_or_create_direct_message_group,
    )

    realm = member.user.realm
    client = get_client("website")
    nobody = get_system_user_group_by_name(SystemGroups.NOBODY, realm.id)
    members = get_system_user_group_by_name(SystemGroups.MEMBERS, realm.id)
    original_any = realm.can_delete_any_message_group_id
    original_own = realm.can_delete_own_message_group_id
    original_deadline = realm.message_content_delete_limit_seconds
    phone = Device.objects.create(user=admin.user, push_token_id=41001)
    mobile = mobile_notifications_queue_name(admin.id)
    assert events.channel.queue_declare(mobile, durable=True).method.message_count == 0
    archived: set[int] = set()
    attachment_ids: list[int] = []
    ids: list[int] = []
    channels: list[Stream] = []
    created_recipients: list[Recipient] = []
    counters_by_id = dict.fromkeys(counters, 0)
    replies: list[dict[str, object]] = []
    pushes = 0

    def dm_recipient(users: list[int]) -> int:
        previous = get_direct_message_group(users)
        group = get_or_create_direct_message_group(users)
        recipient = group.recipient_id
        assert recipient is not None
        if previous is None:
            created_recipients.append(Recipient.objects.get(id=recipient))
        return recipient

    whisper = dm_recipient([member.id, admin.id])
    saved = dm_recipient([member.id])

    def message(
        *,
        channel: Stream | None = None,
        old: bool = False,
        solo: bool = False,
        related: bool = False,
        push: bool = False,
    ) -> Message:
        recipient = channel.recipient_id if channel else (saved if solo else whisper)
        assert recipient is not None
        item = Message.objects.create(
            realm=realm,
            sender=member.user,
            recipient_id=recipient,
            is_channel_message=channel is not None,
            subject="MiXeD topic" if channel else "\x07",
            content="Stage three archive fixture",
            rendered_content="<p>Stage three archive fixture</p>",
            rendered_content_version=1,
            sending_client=client,
            date_sent=now() - timedelta(days=2 if old else 0),
        )
        ids.append(item.id)
        UserMessage.objects.create(
            user_profile=member.user, message=item, flags=int(UserMessage.flags.read)
        )
        if not solo:
            flags = UserMessage.flags.starred
            if push:
                flags |= UserMessage.flags.active_mobile_push_notification
            UserMessage.objects.create(user_profile=admin.user, message=item, flags=int(flags))
        if related:
            Reaction.objects.create(
                user_profile=admin.user,
                message=item,
                emoji_name="thumbs_up",
                emoji_code="1f44d",
                reaction_type=Reaction.UNICODE_EMOJI,
            )
            SubMessage.objects.create(
                sender=member.user,
                message=item,
                msg_type="widget",
                content='{"widget_type":"test"}',
            )
        return item

    def request(
        item: Message,
        upstream: str,
        *,
        web: bool = False,
        actor: Actor = member,
        status: int = 200,
    ) -> float:
        route = f"{'/json' if web else '/api/v1'}/messages/{item.id}"
        counter = counters[actor.id]
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        response, peer = proxy.observe(
            "DELETE",
            actor.host,
            {**(actor.web if web else actor.basic), **FORM},
            f"{route}?client=website&extra=1",
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, route, status=status)
        counters_by_id[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="delete_message_backend",
            since=since,
            label=route,
        )
        reply = json.loads(response[1])
        if status == 200:
            assert reply == OK
        replies.append(reply)
        return elapsed

    def expect(
        item: Message,
        audience: set[int],
        *,
        channel: Stream | None = None,
        first: int | None = None,
        related: bool = False,
        push: bool = False,
        restore: bool = False,
    ) -> None:
        nonlocal pushes
        assert not Message.objects.filter(id=item.id).exists()
        assert not UserMessage.objects.filter(message_id=item.id).exists()
        deleted = ArchivedMessage.objects.select_related("archive_transaction").get(id=item.id)
        archived.add(deleted.archive_transaction_id)
        assert deleted.archive_transaction.realm_id == realm.id
        assert deleted.archive_transaction.type == ArchiveTransaction.MANUAL
        assert not deleted.archive_transaction.restored
        for field in (
            "content",
            "rendered_content",
            "subject",
            "sender_id",
            "recipient_id",
            "date_sent",
        ):
            assert getattr(deleted, field) == getattr(item, field)
        assert (
            set(
                ArchivedUserMessage.objects.filter(message=deleted).values_list(
                    "user_profile_id", flat=True
                )
            )
            == audience
        )
        if related:
            assert ArchivedReaction.objects.get(message=deleted).emoji_name == "thumbs_up"
            assert ArchivedSubMessage.objects.get(message=deleted).msg_type == "widget"
        if push:
            _, props, body = events.channel.basic_get(mobile, auto_ack=True)
            assert props is not None and props.delivery_mode == 2 and body is not None
            assert json.loads(body) == {
                "type": "remove",
                "user_profile_id": admin.id,
                "message_ids": [item.id],
            }
            assert int(
                ArchivedUserMessage.objects.get(message=deleted, user_profile=admin.user).flags
            ) & int(UserMessage.flags.active_mobile_push_notification)
            pushes += 1
        expected: dict[str, object] = {
            "type": "delete_message",
            "message_ids": [item.id],
            "message_type": "private",
        }
        if channel is not None:
            channel.refresh_from_db()
            if first is not None:
                assert channel.first_message_id == first
                event = events.next()
                users = event["users"]
                assert isinstance(users, list)
                assert set(users) == audience
                assert event["event"] == {
                    "type": "stream",
                    "op": "update",
                    "stream_id": channel.id,
                    "name": channel.name,
                    "property": "first_message_id",
                    "value": first,
                }
                events.count += 1
            expected.update(message_type="stream", stream_id=channel.id, topic="mixed topic")
        event = events.next()
        users = event["users"]
        assert isinstance(users, list)
        assert set(users) == audience
        assert event["event"] == expected
        events.count += 1
        events.assert_empty()
        assert events.channel.queue_declare(mobile, passive=True).method.message_count == 0
        if restore:
            assert restore_data_from_archive(deleted.archive_transaction) == 1
            restored = access_message(item.sender, item.id, is_modifying_message=False)
            assert restored.content == item.content
            assert (
                set(
                    UserMessage.objects.filter(message=item).values_list(
                        "user_profile_id", flat=True
                    )
                )
                == audience
            )
            if related:
                assert Reaction.objects.get(message=item).emoji_code == "1f44d"
                assert SubMessage.objects.get(message=item).msg_type == "widget"

    def ready(item: Message) -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("DELETE", member.host, FORM, f"/api/v1/messages/{item.id}")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        dm = message(related=True, push=True)
        request(dm, fallback, actor=admin, status=400)
        events.assert_empty()
        request(dm, upstream)
        expect(dm, {admin.id, member.id}, related=True, push=True, restore=True)
        request(dm, upstream, web=True)
        expect(dm, {admin.id, member.id}, related=True, push=True)
        request(dm, fallback, status=400)
        expired = message(old=True)
        request(expired, fallback, web=True, status=400)
        assert Message.objects.filter(id=expired.id).exists()
        absent = message(solo=True)
        request(absent, fallback, actor=admin, status=400)
        assert Message.objects.filter(id=absent.id).exists()
        channel, created = create_stream_if_needed(
            realm,
            f"stage-three-delete-channel-{len(channels)}",
            acting_user=member.user,
        )
        assert created
        channels.append(channel)
        assert channel.recipient_id is not None
        Subscription.objects.bulk_create(
            [
                Subscription(
                    user_profile=member.user, recipient_id=channel.recipient_id, is_user_active=True
                ),
                Subscription(
                    user_profile=admin.user, recipient_id=channel.recipient_id, is_user_active=True
                ),
            ]
        )
        first, next_item = message(channel=channel), message(channel=channel)
        channel.first_message_id = first.id
        channel.save(update_fields=["first_message_id"])
        request(first, upstream, web=True)
        expect(first, {admin.id, member.id}, channel=channel, first=next_item.id)
        with_attachment = message()
        attachment = Attachment.objects.create(
            owner=member.user,
            realm=realm,
            path_id=f"{realm.id}/stage-three-delete/{with_attachment.id}.txt",
            file_name="attachment.txt",
            content_type="text/plain",
            size=5,
        )
        attachment.messages.add(with_attachment)
        attachment_ids.append(attachment.id)
        request(with_attachment, fallback, web=True)
        expect(with_attachment, {admin.id, member.id})
        assert ArchivedAttachment.objects.filter(
            id=attachment.id, messages__id=with_attachment.id
        ).exists()
        timings: list[float] = []
        for _ in range(5):
            self_message = message(solo=True)
            timings.append(request(self_message, upstream))
            expect(self_message, {member.id})
        return median(timings[1:])

    realm.can_delete_own_message_group = members
    realm.can_delete_any_message_group = nobody
    realm.message_content_delete_limit_seconds = 3600
    realm.save(
        update_fields=[
            "can_delete_own_message_group",
            "can_delete_any_message_group",
            "message_content_delete_limit_seconds",
        ]
    )
    try:
        sample = message(solo=True)
        ready(sample)
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, replies = replies, []
        with rust_http_service(
            {**environment, CONFIG: str(settings.MOBILE_NOTIFICATIONS_SHARDS)}
        ) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(sample)
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert replies == reference
        before = counters[member.id].sample()
        assert (
            proxy.request("DELETE", member.host, member.basic, f"/api/v1/messages/{sample.id}")[0]
            == 502
        )
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready(sample)
        request(sample, proxy.django_address, web=True)
        expect(sample, {member.id})
        for id, counter in counters.items():
            counter.verify_total(counters_by_id[id])
        activity.assert_empty()
        print(
            f"{proxy.requests} message deletion TLS requests, {activity.count} quota charges and activities, {events.count} ordered message events and {pushes} push removals"
        )
        print(f"Median message deletion: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        realm.can_delete_any_message_group_id = original_any
        realm.can_delete_own_message_group_id = original_own
        realm.message_content_delete_limit_seconds = original_deadline
        realm.save(
            update_fields=[
                "can_delete_any_message_group",
                "can_delete_own_message_group",
                "message_content_delete_limit_seconds",
            ]
        )
        phone.delete()
        ArchiveTransaction.objects.filter(id__in=archived).delete()
        Message.objects.filter(id__in=ids).delete()
        Attachment.objects.filter(id__in=attachment_ids).delete()
        ArchivedAttachment.objects.filter(id__in=attachment_ids).delete()
        for channel in channels:
            channel.delete()
        for recipient in created_recipients:
            recipient.delete()

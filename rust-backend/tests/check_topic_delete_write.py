# ruff: noqa: INP001
"""Compare topic deletion batches and stale topic preferences through TLS."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from django.conf import settings
from django.utils.timezone import now
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import Message, Stream

MAP = "topic-delete-write-map.conf"
ROUTES = "topic-delete-write-routes.conf"
CONFIG = "ZULIP_RUST_MESSAGE_DELETE_MOBILE_SHARDS"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
OK = {"result": "success", "msg": "", "complete": True, "ignored_parameters_unsupported": ["extra"]}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.streams import create_stream_if_needed
    from zerver.lib.user_topics import get_topic_mutes
    from zerver.models import (
        ArchivedMessage,
        ArchiveTransaction,
        Message,
        Subscription,
        UserMessage,
        UserTopic,
    )
    from zerver.models.clients import get_client

    realm = admin.user.realm
    client = get_client("website")
    channels: list[Stream] = []
    archives: set[int] = set()
    counters_by_id = dict.fromkeys(counters, 0)
    results: list[dict[str, object]] = []

    def channel(*, private: bool = False) -> Stream:
        row, created = create_stream_if_needed(
            realm,
            f"stage-three-delete-topic-{len(channels)}",
            acting_user=admin.user,
            invite_only=private,
            history_public_to_subscribers=not private,
        )
        assert created and row.recipient_id is not None
        channels.append(row)
        Subscription.objects.bulk_create(
            [
                Subscription(
                    user_profile=person.user, recipient_id=row.recipient_id, is_user_active=True
                )
                for person in (admin, member)
            ]
        )
        return row

    def message(stream: Stream, topic: str, *, only_member: bool = False) -> Message:
        row = Message.objects.create(
            realm=realm,
            sender=member.user,
            recipient_id=stream.recipient_id,
            is_channel_message=True,
            subject=topic,
            content="Stage three topic archive fixture",
            rendered_content="<p>Stage three topic archive fixture</p>",
            rendered_content_version=1,
            sending_client=client,
            date_sent=now(),
        )
        UserMessage.objects.create(
            user_profile=member.user, message=row, flags=int(UserMessage.flags.read)
        )
        if not only_member:
            UserMessage.objects.create(
                user_profile=admin.user, message=row, flags=int(UserMessage.flags.read)
            )
        return row

    def mute(stream: Stream, topic: str, person: Actor) -> None:
        UserTopic.objects.create(
            stream=stream,
            recipient_id=stream.recipient_id,
            topic_name=topic,
            user_profile=person.user,
            visibility_policy=UserTopic.VisibilityPolicy.MUTED,
            last_updated=now(),
        )

    def url(stream: Stream, web: bool) -> str:
        return f"{'/json' if web else '/api/v1'}/streams/{stream.id}/delete_topic"

    def request(
        stream: Stream,
        topic: str,
        upstream: str,
        *,
        web: bool = False,
        actor: Actor = admin,
        status: int = 200,
    ) -> float:
        path = url(stream, web)
        counter = counters[actor.id]
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        result, peer = proxy.observe(
            "POST",
            actor.host,
            {**(actor.web if web else actor.basic), **FORM},
            f"{path}?client=website&extra=1",
            body=urlencode({"topic_name": topic}),
        )
        elapsed = (perf_counter() - started) * 1000
        assert (result[0], peer) == (status, upstream), (result[0], peer, result[1])
        counter.record_allowed(before, result, path, status=status)
        counters_by_id[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="delete_in_topic",
            since=since,
            label=path,
        )
        body = json.loads(result[1])
        if status == 200:
            assert body == OK
        results.append(body)
        return elapsed

    def verify_deletion(
        stream: Stream, topic: str, deleted: list[int], *, first: int | None = None
    ) -> None:
        assert not Message.objects.filter(id__in=deleted).exists()
        rows = list(ArchivedMessage.objects.filter(id__in=deleted).order_by("id"))
        assert [row.id for row in rows] == sorted(deleted)
        txn = {row.archive_transaction_id for row in rows}
        assert len(txn) == 1
        archives.update(txn)
        if first is not None:
            stream.refresh_from_db()
            assert stream.first_message_id == first
            notice = events.next()
            assert set(notice["users"]) == {admin.id, member.id}
            assert notice["event"] == {
                "type": "stream",
                "op": "update",
                "stream_id": stream.id,
                "name": stream.name,
                "property": "first_message_id",
                "value": first,
            }
            events.count += 1
        notice = events.next()
        assert set(notice["users"]) == {admin.id, member.id}
        assert notice["event"] == {
            "type": "delete_message",
            "message_ids": sorted(deleted),
            "message_type": "stream",
            "stream_id": stream.id,
            "topic": topic,
        }
        events.count += 1

    def verify_preference(stream: Stream, topic: str, who: Actor) -> None:
        assert not UserTopic.objects.filter(
            stream=stream, user_profile=who.user, topic_name__iexact=topic
        ).exists()
        notice = events.next()
        assert notice == {
            "users": [who.id],
            "event": {"type": "muted_topics", "muted_topics": get_topic_mutes(who.user)},
        }
        notice = events.next()
        assert notice["users"] == [who.id]
        event = notice["event"]
        stamp = event.pop("last_updated")
        assert abs(stamp - int(time())) < 15
        assert event == {
            "type": "user_topic",
            "stream_id": stream.id,
            "topic_name": topic,
            "visibility_policy": 0,
        }
        events.count += 2
        events.assert_empty()

    def ready(stream: Stream) -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request(
                "POST", admin.host, FORM, url(stream, False), body="topic_name=sample"
            )[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        public = channel()
        first = message(public, "TaRgEt")
        second = message(public, "target")
        other = message(public, "spared")
        public.first_message_id = first.id
        public.save(update_fields=["first_message_id"])
        mute(public, "TARGET", member)
        request(public, "target", fallback, actor=member, status=400)
        assert Message.objects.filter(id__in=[first.id, second.id]).count() == 2
        events.assert_empty()
        request(public, "target", upstream)
        verify_deletion(public, "target", [first.id, second.id], first=other.id)
        verify_preference(public, "target", member)
        assert Message.objects.filter(id=other.id).exists()
        request(public, "target", upstream, web=True)
        events.assert_empty()
        protected = channel(private=True)
        visible = message(protected, "Restricted")
        hidden = message(protected, "restricted", only_member=True)
        mute(protected, "restricted", admin)
        mute(protected, "restricted", member)
        request(protected, "restricted", upstream, web=True)
        verify_deletion(protected, "restricted", [visible.id])
        verify_preference(protected, "restricted", admin)
        assert UserTopic.objects.filter(
            stream=protected, user_profile=member.user, topic_name="restricted"
        ).exists()
        assert Message.objects.filter(id=hidden.id).exists()
        empty = message(public, "")
        request(public, "general chat", upstream)
        verify_deletion(public, "", [empty.id])
        events.assert_empty()
        timings: list[float] = []
        for index in range(5):
            topic = f"Archive {index}"
            row = message(public, topic)
            timings.append(request(public, topic, upstream))
            verify_deletion(public, topic.lower(), [row.id])
            events.assert_empty()
        return median(timings[1:])

    try:
        initially_empty = channel()
        ready(initially_empty)
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, results = results, []
        with rust_http_service(
            {**environment, CONFIG: str(settings.MOBILE_NOTIFICATIONS_SHARDS)}
        ) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(initially_empty)
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert results == reference
        before = counters[admin.id].sample()
        assert (
            proxy.request(
                "POST",
                admin.host,
                {**admin.web, **FORM},
                url(initially_empty, True),
                body="topic_name=sample",
            )[0]
            == 502
        )
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready(initially_empty)
        request(initially_empty, "sample", proxy.django_address, web=True)
        events.assert_empty()
        for id, counter in counters.items():
            counter.verify_total(counters_by_id[id])
        activity.assert_empty()
        print(
            f"{proxy.requests} topic deletion TLS requests, {activity.count} quota charges and activities, {events.count} ordered archive and topic events"
        )
        print(f"Median topic deletion: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        ArchiveTransaction.objects.filter(id__in=archives).delete()
        Message.objects.filter(
            realm=realm, recipient_id__in=[row.recipient_id for row in channels]
        ).delete()
        for row in channels:
            row.delete()

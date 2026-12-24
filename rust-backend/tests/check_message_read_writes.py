# ruff: noqa: INP001
"""Rehearse channel and topic mark-as-read accounting and push cleanup."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1"
WEB = "/json"
MAP = "message-read-write-map.conf"
ROUTES = "message-read-write-routes.conf"


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from django.utils.timezone import now as timezone_now

    from analytics.models import UserCount
    from zerver.lib.queue import mobile_notifications_queue_name
    from zerver.lib.streams import create_stream_if_needed
    from zerver.models import Message, NamedUserGroup, PushDeviceToken, Recipient, UserMessage
    from zerver.models.clients import get_client

    realm = admin.user.realm
    client = get_client("website")
    nobody = NamedUserGroup.objects.get(realm=realm, name="role:nobody", is_system_group=True)
    public, _ = create_stream_if_needed(realm, "Stage three read flag proof")
    private, _ = create_stream_if_needed(
        realm,
        "Stage three inaccessible read flag proof",
        invite_only=True,
        can_subscribe_group=nobody,
        can_add_subscribers_group=nobody,
    )
    public_recipient = public.recipient_id
    private_recipient = private.recipient_id
    assert public_recipient is not None and private_recipient is not None
    mobile = mobile_notifications_queue_name(member.id)
    initial_push = events.channel.queue_declare(mobile, durable=True)
    assert initial_push.method.message_count == initial_push.method.consumer_count == 0
    assert not PushDeviceToken.objects.filter(user=member.user).exists()
    token: PushDeviceToken | None = None
    seen: list[dict[str, object]] = []
    stats = UserCount.objects.filter(
        user=member.user, property__in=["messages_read::hour", "messages_read_interactions::hour"]
    )
    initial_stats = dict(stats.values_list("id", "value"))

    def message(topic: str) -> Message:
        return Message.objects.create(
            sender=admin.user,
            realm=realm,
            recipient_id=public_recipient,
            is_channel_message=True,
            subject=topic,
            content="Read flag proof",
            rendered_content="<p>Read flag proof</p>",
            date_sent=timezone_now(),
            sending_client=client,
        )

    first, second, unrelated, empty = (message(topic) for topic in ("First", "first", "Other", ""))
    messages = [first, second, unrelated, empty]
    ids = [row.id for row in messages]
    rows = UserMessage.objects.filter(user_profile=member.user, message_id__in=ids)

    def restore_stats() -> None:
        stats.exclude(id__in=initial_stats).delete()
        for id, value in initial_stats.items():
            stats.filter(id=id).update(value=value)

    def verify_stats(read: int, interactions: int) -> None:
        totals = dict.fromkeys(["messages_read::hour", "messages_read_interactions::hour"], 0)
        for id, name, value in stats.values_list("id", "property", "value"):
            totals[name] += value - initial_stats.get(id, 0)
        assert totals == {
            "messages_read::hour": read,
            "messages_read_interactions::hour": interactions,
        }

    def request(
        path: str,
        upstream: str,
        *,
        stream_id: int = public.id,
        topic: str | None = None,
        status: int = 200,
        changed: list[int] | None = None,
    ) -> float:
        target = "mark_stream_as_read" if topic is None else "mark_topic_as_read"
        form = {"stream_id": str(stream_id)}
        if topic is not None:
            form["topic_name"] = topic
        headers = member.basic if path == API else member.web
        counter = counters[member.id]
        before = counter.sample()
        since = int(time())
        begin = perf_counter()
        response, peer = proxy.observe(
            "POST",
            member.host,
            {**headers, "Content-Type": "application/x-www-form-urlencoded"},
            f"{path}/{target}?client=website&extra=1",
            body=urlencode(form),
        )
        elapsed = (perf_counter() - begin) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        activity.expect(
            user_id=member.id, client_id=client.id, query=target, since=since, label=path
        )
        data = json.loads(response[1])
        seen.append(data)
        if status == 200:
            assert data == {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
        if changed is not None:
            notice = events.next()
            assert notice["event"] == {
                "type": "update_message_flags",
                "op": "add",
                "operation": "add",
                "flag": "read",
                "messages": changed,
                "all": False,
            }
            assert notice["users"] == [member.id]
            events.count += 1
        return elapsed

    def ready() -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            available = all(
                proxy.request(
                    "POST",
                    member.host,
                    {"Content-Type": "application/x-www-form-urlencoded"},
                    f"{base}/{target}",
                    body=f"stream_id={public.id}&topic_name=First",
                )[0]
                in {401, 403}
                for base, target in ((API, "mark_stream_as_read"), (WEB, "mark_topic_as_read"))
            )
            consecutive = consecutive + 1 if available else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    def replay(upstream: str) -> float:
        nonlocal token
        restore_stats()
        rows.delete()
        push = int(UserMessage.flags.active_mobile_push_notification)
        read = int(UserMessage.flags.read)
        UserMessage.objects.bulk_create(
            [
                UserMessage(
                    user_profile=member.user, message=message, flags=push if index != 3 else 0
                )
                for index, message in enumerate(messages)
            ]
        )
        request(WEB, upstream, topic="FIRST", changed=[first.id, second.id])
        current = {row.message_id: int(row.flags) for row in rows}
        assert current == {first.id: read, second.id: read, unrelated.id: push, empty.id: 0}
        verify_stats(2, 1)
        assert events.channel.basic_get(mobile, auto_ack=True)[0] is None

        token = PushDeviceToken.objects.create(
            user=member.user, kind=PushDeviceToken.FCM, token="stage-three-read-proof"
        )
        request(API, upstream, topic="general chat", changed=[unrelated.id, empty.id])
        method, properties, payload = events.channel.basic_get(mobile, auto_ack=True)
        assert properties is not None and payload is not None
        assert method is not None and not method.redelivered and properties.delivery_mode == 2
        assert json.loads(payload) == {
            "type": "remove",
            "user_profile_id": member.id,
            "message_ids": [unrelated.id],
        }
        assert int(rows.get(message=unrelated).flags) == read | push
        verify_stats(4, 2)
        token.delete()
        token = None
        request(WEB, upstream, topic="missing", status=400)
        request(API, upstream, stream_id=private.id, status=400)
        timings = [request(WEB if index % 2 else API, upstream) for index in range(6)]
        events.assert_empty()
        verify_stats(4, 2)
        return median(timings[2:])

    try:
        ready()
        django_ms = replay(proxy.django_address)
        reference, seen = seen, []
        with rust_http_service(
            {
                **environment,
                "ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS": str(settings.MOBILE_NOTIFICATIONS_SHARDS),
            }
        ) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream)
            assert seen == reference
        before = counters[member.id].sample()
        assert (
            proxy.request("POST", member.host, member.basic, f"{API}/mark_stream_as_read")[0] == 502
        )
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        rows.update(flags=0)
        request(WEB, proxy.django_address, changed=ids)
        verify_stats(8, 3)
        events.assert_empty()
        activity.assert_empty()
        counters[member.id].verify_total(21)
        assert events.count == 5
        print(
            f"{proxy.requests} mark-as-read TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered owner events and two push removals"
        )
        print(
            f"Median quiet channel POST over four warmed samples: Django {django_ms:.2f} ms, "
            f"Rust {rust_ms:.2f} ms"
        )
    finally:
        if token is not None:
            token.delete()
        restore_stats()
        Message.objects.filter(id__in=ids).delete()
        public.delete()
        private.delete()
        Recipient.objects.filter(id__in=[public_recipient, private_recipient]).delete()

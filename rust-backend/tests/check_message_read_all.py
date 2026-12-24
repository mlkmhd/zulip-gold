# ruff: noqa: INP001
"""Rehearse batching, analytics and push removal when marking all messages read."""

from __future__ import annotations

import json
from time import perf_counter, time

from check_draft_workflow import Actor, Events
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/mark_all_as_read"
WEB = "/json/mark_all_as_read"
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
    from django.db.models import F
    from django.utils.timezone import now as timezone_now

    from analytics.models import UserCount
    from zerver.lib.queue import mobile_notifications_queue_name
    from zerver.lib.streams import create_stream_if_needed
    from zerver.models import Message, PushDeviceToken, Recipient, UserMessage
    from zerver.models.clients import get_client

    realm = member.user.realm
    client = get_client("website")
    channel, _ = create_stream_if_needed(realm, "Stage three batched reads")
    recipient = channel.recipient_id
    assert recipient is not None
    now = timezone_now()
    message_count = 2001
    created = Message.objects.bulk_create(
        [
            Message(
                sender=admin.user,
                realm=realm,
                recipient_id=recipient,
                is_channel_message=True,
                subject="Read all proof",
                content="Read all proof",
                rendered_content="<p>Read all proof</p>",
                date_sent=now,
                sending_client=client,
            )
            for _ in range(message_count)
        ]
    )
    ids = [row.id for row in created]
    original_rows = UserMessage.objects.filter(user_profile=member.user)
    original_flags = {row.id: int(row.flags) for row in original_rows}
    rows = UserMessage.objects.filter(user_profile=member.user, message_id__in=ids)
    stats = UserCount.objects.filter(
        user=member.user, property__in=["messages_read::hour", "messages_read_interactions::hour"]
    )
    initial_stats = dict(stats.values_list("id", "value"))
    queue = mobile_notifications_queue_name(member.id)
    assert events.channel.queue_declare(queue, durable=True).method.message_count == 0
    token: PushDeviceToken | None = None
    read = int(UserMessage.flags.read)
    push = int(UserMessage.flags.active_mobile_push_notification)

    def restore_stats() -> None:
        stats.exclude(id__in=initial_stats).delete()
        for id, value in initial_stats.items():
            stats.filter(id=id).update(value=value)

    def request(path: str, upstream: str) -> float:
        auth = member.basic if path == API else member.web
        counter = counters[member.id]
        before = counter.sample()
        since = int(time())
        begin = perf_counter()
        response, peer = proxy.observe(
            "POST",
            member.host,
            {**auth, "Content-Type": "application/x-www-form-urlencoded"},
            path + "?client=website&extra=1",
        )
        duration = (perf_counter() - begin) * 1000
        assert (response[0], peer) == (200, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path)
        activity.expect(
            user_id=member.id,
            client_id=client.id,
            query="mark_all_as_read",
            since=since,
            label=path,
        )
        assert json.loads(response[1]) == {
            "result": "success",
            "msg": "",
            "ignored_parameters_unsupported": ["extra"],
            "complete": True,
        }
        notice = events.next()
        assert notice["users"] == [member.id]
        assert notice["event"] == {
            "type": "update_message_flags",
            "op": "add",
            "operation": "add",
            "flag": "read",
            "all": True,
            "messages": [],
        }
        events.count += 1
        return duration

    def ready() -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            available = all(
                proxy.request("POST", member.host, {}, path)[0] in {401, 403} for path in (API, WEB)
            )
            consecutive = consecutive + 1 if available else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    def replay(path: str, upstream: str) -> float:
        restore_stats()
        rows.delete()
        UserMessage.objects.bulk_create(
            [
                UserMessage(
                    user_profile=member.user, message_id=id, flags=push if index in {0, 2000} else 0
                )
                for index, id in enumerate(ids)
            ]
        )
        duration = request(path, upstream)
        assert rows.count() == message_count
        assert {row.message_id for row in rows if int(row.flags) & read} == set(ids)
        method, properties, payload = events.channel.basic_get(queue, auto_ack=True)
        assert properties is not None and payload is not None
        assert method is not None and not method.redelivered and properties.delivery_mode == 2
        expected = json.loads(payload)
        assert set(expected.pop("message_ids")) == {ids[0], ids[-1]}
        assert expected == {"type": "remove", "user_profile_id": member.id}
        assert {row.message_id for row in rows.all() if int(row.flags) & push} == {ids[0], ids[-1]}
        totals = dict.fromkeys(["messages_read::hour", "messages_read_interactions::hour"], 0)
        for id, prop, value in stats.values_list("id", "property", "value"):
            totals[prop] += value - initial_stats.get(id, 0)
        assert totals == {
            "messages_read::hour": message_count,
            "messages_read_interactions::hour": 2,
        }
        return duration

    try:
        original_rows.update(flags=F("flags").bitor(read).bitand(~push))
        token = PushDeviceToken.objects.create(
            user=member.user, kind=PushDeviceToken.FCM, token="stage-three-read-all-proof"
        )
        ready()
        django_ms = replay(API, proxy.django_address)
        with rust_http_service(
            {
                **environment,
                "ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS": str(settings.MOBILE_NOTIFICATIONS_SHARDS),
            }
        ) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(WEB, upstream)
        before = counters[member.id].sample()
        assert proxy.request("POST", member.host, member.basic, API)[0] == 502
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        rows.delete()
        request(WEB, proxy.django_address)
        events.assert_empty()
        activity.assert_empty()
        assert events.count == 3
        counters[member.id].verify_total(3)
        print(
            f"{proxy.requests} mark-all TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered owner events and two push removals"
        )
        print(f"Mark-all POST across two batches: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        if token is not None:
            token.delete()
        restore_stats()
        rows.delete()
        existing = list(original_rows.filter(id__in=original_flags))
        for row in existing:
            row.flags = original_flags[row.id]
        UserMessage.objects.bulk_update(existing, ["flags"])
        Message.objects.filter(id__in=ids).delete()
        channel.delete()
        Recipient.objects.filter(id=recipient).delete()

# ruff: noqa: INP001
"""Rehearse transactional message flags and private events on both aliases."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/messages/flags"
WEB = "/json/messages/flags"
MAP = "message-flags-write-map.conf"
ROUTES = "message-flags-write-routes.conf"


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
    from zerver.lib.user_message import DEFAULT_HISTORICAL_FLAGS
    from zerver.management.commands.export_rust_alert_word_cache import (
        lowercase_tables,
        publish_json,
    )
    from zerver.models import (
        Message,
        NamedUserGroup,
        PushDeviceToken,
        Recipient,
        Subscription,
        UserMessage,
        UserTopic,
    )
    from zerver.models.clients import get_client
    from zerver.models.recipients import (
        get_direct_message_group,
        get_or_create_direct_message_group,
    )

    realm = admin.user.realm
    client = get_client("website")
    nobody = NamedUserGroup.objects.get(realm=realm, name="role:nobody", is_system_group=True)
    public, _ = create_stream_if_needed(realm, "Stage three flag history")
    unsubscribed, _ = create_stream_if_needed(realm, "Stage three flag unsubscribed")
    original_group = get_direct_message_group([admin.id, member.id])
    direct_group = get_or_create_direct_message_group([admin.id, member.id])
    lowercase = Path(environment["ZULIP_RUST_DJANGO_SECRET_KEY_FILE"]).with_name(
        "flag-lowercase.json"
    )
    publish_json(lowercase, lowercase_tables())
    restricted, _ = create_stream_if_needed(
        realm,
        "Stage three flag private history",
        invite_only=True,
        history_public_to_subscribers=False,
        can_subscribe_group=nobody,
        can_add_subscribers_group=nobody,
    )
    public_recipient = public.recipient_id
    restricted_recipient = restricted.recipient_id
    unsubscribed_recipient = unsubscribed.recipient_id
    direct_recipient = direct_group.recipient_id
    assert public_recipient is not None
    assert restricted_recipient is not None
    assert unsubscribed_recipient is not None
    assert direct_recipient is not None
    existing_mask = int(UserMessage.flags.mentioned | UserMessage.flags.read)
    replies: list[dict[str, object]] = []
    mobile = mobile_notifications_queue_name(member.id)
    assert events.channel.queue_declare(mobile, durable=True).method.message_count == 0
    tokens = PushDeviceToken.objects.filter(user=member.user)
    assert not tokens.exists()
    stats = UserCount.objects.filter(
        user=member.user, property__in=["messages_read::hour", "messages_read_interactions::hour"]
    )
    initial_stats = dict(stats.values_list("id", "value"))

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

    def message(recipient: int, *, topic: str = "Flag proof", channel: bool = True) -> Message:
        return Message.objects.create(
            sender=admin.user,
            realm=realm,
            recipient_id=recipient,
            is_channel_message=channel,
            subject=topic,
            content="Original flag fixture message",
            rendered_content="<p>Original flag fixture message</p>",
            date_sent=timezone_now(),
            sending_client=client,
        )

    first = message(public_recipient)
    history = message(public_recipient)
    hidden = message(restricted_recipient)
    unregistered = message(public_recipient)
    registered = message(public_recipient)
    historic = message(public_recipient, topic="AΣ")
    ignored_message = message(unsubscribed_recipient)
    dm = message(direct_recipient, channel=False, topic="")
    all_ids = [
        item.id
        for item in (
            first,
            history,
            hidden,
            unregistered,
            registered,
            historic,
            ignored_message,
            dm,
        )
    ]
    rows = UserMessage.objects.filter(user_profile=member.user, message_id__in=all_ids)

    def request(
        path: str,
        upstream: str,
        flag: str,
        op: str,
        ids: list[int],
        *,
        status: int = 200,
        changed: list[int] | None = None,
        details: dict[str, object] | None = None,
        ignored: list[int] | None = None,
    ) -> float:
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
            body=urlencode({"flag": flag, "op": op, "messages": json.dumps(ids)}),
        )
        duration = (perf_counter() - begin) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        activity.expect(
            user_id=member.id,
            client_id=client.id,
            query="update_message_flags",
            since=since,
            label=path,
        )
        reply = json.loads(response[1])
        replies.append(reply)
        if status == 200:
            assert reply == {
                "result": "success",
                "msg": "",
                "messages": ids,
                "ignored_because_not_subscribed_channels": ignored or [],
                "ignored_parameters_unsupported": ["extra"],
            }
        if changed is not None:
            notice = events.next()
            assert notice["users"] == [member.id]
            expected: dict[str, object] = {
                "type": "update_message_flags",
                "op": op,
                "operation": op,
                "flag": flag,
                "messages": changed,
                "all": False,
            }
            if details is not None:
                expected["message_details"] = details
            assert notice["event"] == expected, notice["event"]
            events.count += 1
        return duration

    def state(expected: dict[int, int]) -> None:
        observed = {row.message_id: int(row.flags) for row in rows.all()}
        assert observed == expected, (observed, expected)

    def ready() -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            available = all(
                proxy.request(
                    "POST",
                    member.host,
                    {"Content-Type": "application/x-www-form-urlencoded"},
                    path,
                    body="op=add&flag=starred&messages=%5B%5D",
                )[0]
                in {401, 403}
                for path in (API, WEB)
            )
            consecutive = consecutive + 1 if available else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        restore_stats()
        rows.delete()
        UserMessage.objects.create(user_profile=member.user, message=first, flags=existing_mask)
        request(API, upstream, "starred", "add", [first.id, hidden.id], status=400)
        state({first.id: existing_mask})
        events.assert_empty()
        ids = [history.id, first.id, history.id]
        request(WEB, upstream, "starred", "add", ids, changed=ids)
        star = int(UserMessage.flags.starred)
        collapsed = int(UserMessage.flags.collapsed)
        preview = int(UserMessage.flags.hide_link_previews)
        state({first.id: existing_mask | star, history.id: DEFAULT_HISTORICAL_FLAGS | star})
        request(API, upstream, "starred", "add", ids, changed=[])
        request(WEB, upstream, "collapsed", "add", ids, changed=ids)
        request(API, upstream, "hide_link_previews", "add", [history.id], changed=[history.id])
        state(
            {
                first.id: existing_mask | star | collapsed,
                history.id: DEFAULT_HISTORICAL_FLAGS | star | collapsed | preview,
            }
        )
        request(API, upstream, "starred", "remove", [hidden.id, history.id], changed=[history.id])
        request(WEB, fallback, "record", "remove", [], status=400)
        request(WEB, fallback, "starred", "flip", [first.id], status=400)
        state(
            {
                first.id: existing_mask | star | collapsed,
                history.id: DEFAULT_HISTORICAL_FLAGS | collapsed | preview,
            }
        )
        timings = [
            request(
                API,
                upstream,
                "collapsed",
                "remove" if index % 2 == 0 else "add",
                [first.id],
                changed=[first.id],
            )
            for index in range(6)
        ]
        read = int(UserMessage.flags.read)
        push = int(UserMessage.flags.active_mobile_push_notification)
        UserMessage.objects.bulk_create(
            [
                UserMessage(user_profile=member.user, message=message, flags=push)
                for message in (unregistered, registered)
            ]
        )
        request(
            WEB,
            upstream,
            "read",
            "add",
            [unregistered.id, hidden.id, unregistered.id],
            changed=[unregistered.id, unregistered.id],
        )
        assert int(rows.get(message=unregistered).flags) == read
        assert not rows.filter(message=hidden).exists()
        assert events.channel.basic_get(mobile, auto_ack=True)[0] is None
        verify_stats(2, 1)
        token = tokens.create(
            user=member.user, kind=PushDeviceToken.FCM, token="stage-three-explicit-read-proof"
        )
        try:
            request(API, upstream, "read", "add", [registered.id], changed=[registered.id])
            assert int(rows.get(message=registered).flags) == read | push
            method, properties, payload = events.channel.basic_get(mobile, auto_ack=True)
            assert properties is not None and payload is not None
            assert method is not None and not method.redelivered and properties.delivery_mode == 2
            assert json.loads(payload) == {
                "type": "remove",
                "user_profile_id": member.id,
                "message_ids": [registered.id],
            }
            request(WEB, upstream, "read", "add", [registered.id, hidden.id], changed=[])
            assert events.channel.basic_get(mobile, auto_ack=True)[0] is None
            verify_stats(3, 2)
        finally:
            token.delete()
        subscription = Subscription.objects.create(
            user_profile=member.user,
            recipient_id=public_recipient,
            active=True,
            is_user_active=True,
            is_muted=True,
        )
        topic = UserTopic.objects.create(
            user_profile=member.user,
            stream=public,
            recipient_id=public_recipient,
            topic_name="aς",
            visibility_policy=UserTopic.VisibilityPolicy.FOLLOWED,
        )
        private_mask = int(UserMessage.flags.is_private)
        UserMessage.objects.create(user_profile=member.user, message=dm, flags=read | private_mask)
        try:
            request(
                API,
                upstream,
                "read",
                "remove",
                [first.id, historic.id, ignored_message.id, dm.id, first.id],
                changed=[first.id, historic.id, dm.id, first.id],
                ignored=[unsubscribed.id],
                details={
                    str(first.id): {
                        "type": "stream",
                        "stream_id": public.id,
                        "topic": "Flag proof",
                        "unmuted_stream_msg": False,
                        "mentioned": True,
                    },
                    str(historic.id): {
                        "type": "stream",
                        "stream_id": public.id,
                        "topic": "AΣ",
                        "unmuted_stream_msg": True,
                    },
                    str(dm.id): {"type": "private", "user_ids": [admin.id]},
                },
            )
            assert int(rows.get(message=historic).flags) == DEFAULT_HISTORICAL_FLAGS & ~read
            assert int(rows.get(message=dm).flags) == private_mask
            assert not rows.filter(message=ignored_message).exists()
            request(
                WEB,
                upstream,
                "read",
                "remove",
                [first.id, dm.id, ignored_message.id],
                changed=[],
                details={},
                ignored=[unsubscribed.id],
            )
            request(API, upstream, "read", "remove", [0, registered.id], status=400)
            assert int(rows.get(message=registered).flags) == read | push
            verify_stats(3, 2)
        finally:
            topic.delete()
            subscription.delete()
        events.assert_empty()
        return median(timings[2:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, replies = replies, []
        with rust_http_service(
            {
                **environment,
                "ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS": str(settings.MOBILE_NOTIFICATIONS_SHARDS),
                "ZULIP_RUST_CHANNEL_TOPICS_LOWERCASE_FILE": str(lowercase),
            }
        ) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert replies == reference
        before = counters[member.id].sample()
        assert proxy.request("POST", member.host, member.basic, API)[0] == 502
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        request(WEB, proxy.django_address, "hide_link_previews", "remove", [], changed=[])
        counters[member.id].verify_total(41)
        events.assert_empty()
        activity.assert_empty()
        assert events.count == 33
        print(
            f"{proxy.requests} flag TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered owner events and two push removals"
        )
        print(
            f"Median collapse POST over four warmed samples: Django {django_ms:.2f} ms, "
            f"Rust {rust_ms:.2f} ms"
        )
    finally:
        restore_stats()
        Message.objects.filter(id__in=all_ids).delete()
        recipients = [public_recipient, restricted_recipient, unsubscribed_recipient]
        public.delete()
        restricted.delete()
        unsubscribed.delete()
        if original_group is None:
            recipients.append(direct_recipient)
            direct_group.delete()
        Recipient.objects.filter(id__in=recipients).delete()

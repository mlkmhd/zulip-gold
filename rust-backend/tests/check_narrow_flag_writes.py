# ruff: noqa: INP001
"""Compare narrow selects, flag changes and private events through both aliases."""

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

API = "/api/v1/messages/flags/narrow"
WEB = "/json/messages/flags/narrow"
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
    from zerver.lib.streams import create_stream_if_needed
    from zerver.lib.user_message import DEFAULT_HISTORICAL_FLAGS
    from zerver.management.commands.export_rust_alert_word_cache import (
        lowercase_tables,
        publish_json,
    )
    from zerver.models import Message, Recipient, Subscription, UserMessage
    from zerver.models.clients import get_client
    from zerver.models.recipients import get_or_create_direct_message_group

    realm = admin.user.realm
    client = get_client("website")
    channel, _ = create_stream_if_needed(realm, "Stage three narrow flag writes")
    channel_recipient = channel.recipient_id
    assert channel_recipient is not None
    Subscription.objects.create(
        user_profile=member.user,
        recipient_id=channel_recipient,
        active=True,
        is_user_active=True,
    )
    lowercase = Path(environment["ZULIP_RUST_DJANGO_SECRET_KEY_FILE"]).with_name(
        "narrow-flags-lowercase.json"
    )
    publish_json(lowercase, lowercase_tables())
    listener = {
        **environment,
        "ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS": str(settings.MOBILE_NOTIFICATIONS_SHARDS),
        "ZULIP_RUST_CHANNEL_TOPICS_LOWERCASE_FILE": str(lowercase),
    }

    def message(topic: str, direct_recipient: int | None = None) -> Message:
        return Message.objects.create(
            sender=admin.user,
            realm=realm,
            recipient_id=channel_recipient if direct_recipient is None else direct_recipient,
            is_channel_message=direct_recipient is None,
            subject=topic,
            content="Original narrow flag proof",
            rendered_content="<p>Original narrow flag proof</p>",
            rendered_content_version=1,
            date_sent=timezone_now(),
            sending_client=client,
        )

    first, middle, last = (message(name) for name in ("First", "Middle", "Last"))
    ids = [row.id for row in (first, middle, last)]
    direct_recipient = get_or_create_direct_message_group([admin.id, member.id]).recipient_id
    assert direct_recipient is not None
    direct = message(Message.DM_TOPIC, direct_recipient)
    direct_flags = int(UserMessage.flags.is_private) | int(UserMessage.flags.read)
    direct_receipt = UserMessage.objects.create(
        user_profile=member.user, message=direct, flags=direct_flags
    )
    owned = UserMessage.objects.filter(user_profile=member.user, message_id__in=ids)
    stats = UserCount.objects.filter(
        user=member.user,
        property__in=["messages_read::hour", "messages_read_interactions::hour"],
    )
    before_stats = dict(stats.values_list("id", "value"))
    counter = counters[member.id]
    bodies: list[dict[str, object]] = []
    read = int(UserMessage.flags.read)
    star = int(UserMessage.flags.starred)

    def restore_stats() -> None:
        stats.exclude(id__in=before_stats).delete()
        for id, value in before_stats.items():
            stats.filter(id=id).update(value=value)

    def verify_stats() -> None:
        changes = dict.fromkeys(["messages_read::hour", "messages_read_interactions::hour"], 0)
        for id, prop, value in stats.values_list("id", "property", "value"):
            changes[prop] += value - before_stats.get(id, 0)
        assert tuple(changes.values()) == (1, 1)

    def request(
        base: str,
        upstream: str,
        flag: str,
        operation: str,
        anchor: int | str,
        before: int,
        after: int,
        *,
        include: bool = True,
        processed: list[int] | None = None,
        changed: list[int] | None = None,
        details: dict[str, object] | None = None,
        oldest: bool = False,
        newest: bool = False,
        status: int = 200,
        narrow: list[dict[str, object]] | None = None,
    ) -> float:
        auth = member.basic if base == API else member.web
        quota = counter.sample()
        since = int(time())
        started = perf_counter()
        response, peer = proxy.observe(
            "POST",
            member.host,
            {**auth, "Content-Type": "application/x-www-form-urlencoded"},
            f"{base}?client=website&extra=1",
            body=urlencode(
                {
                    "flag": flag,
                    "op": operation,
                    "anchor": anchor,
                    "num_before": before,
                    "num_after": after,
                    "include_anchor": json.dumps(include),
                    "narrow": json.dumps(
                        [{"operator": "channel", "operand": channel.id}]
                        if narrow is None
                        else narrow
                    ),
                }
            ),
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(quota, response, base, status=status)
        activity.expect(
            user_id=member.id,
            client_id=client.id,
            query="update_message_flags_for_narrow",
            since=since,
            label=base,
        )
        payload = json.loads(response[1])
        bodies.append(payload)
        if processed is not None and changed is not None:
            assert payload == {
                "result": "success",
                "msg": "",
                "processed_count": len(processed),
                "updated_count": len(changed),
                "first_processed_id": processed[0] if processed else None,
                "last_processed_id": processed[-1] if processed else None,
                "found_oldest": oldest,
                "found_newest": newest,
                "ignored_because_not_subscribed_channels": [],
                "ignored_parameters_unsupported": ["extra"],
            }
            notice = events.next()
            assert notice["users"] == [member.id]
            expected: dict[str, object] = {
                "type": "update_message_flags",
                "op": operation,
                "operation": operation,
                "flag": flag,
                "messages": changed,
                "all": False,
            }
            if details is not None:
                expected["message_details"] = details
            assert notice["event"] == expected, notice["event"]
            events.count += 1
        return elapsed

    def ready() -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            response = proxy.request(
                "POST",
                member.host,
                {"Content-Type": "application/x-www-form-urlencoded"},
                API,
                body="op=add&flag=starred&narrow=%5B%5D&anchor=newest&num_before=3&num_after=0",
            )
            consecutive = consecutive + 1 if response[0] == 401 else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        restore_stats()
        owned.delete()
        UserMessage.objects.create(user_profile=member.user, message=first, flags=read)
        UserMessage.objects.create(user_profile=member.user, message=last, flags=0)
        request(API, upstream, "starred", "add", middle.id, 1, 1, processed=ids, changed=ids)
        assert int(owned.get(message=middle).flags) == DEFAULT_HISTORICAL_FLAGS | star
        request(WEB, upstream, "starred", "add", middle.id, 1, 1, processed=ids, changed=[])
        request(
            WEB,
            upstream,
            "starred",
            "remove",
            middle.id,
            1,
            0,
            include=False,
            processed=[first.id],
            changed=[first.id],
        )
        request(
            API,
            upstream,
            "read",
            "add",
            "newest",
            4,
            0,
            processed=ids,
            changed=[last.id],
            oldest=True,
            newest=True,
        )
        verify_stats()
        request(
            WEB,
            upstream,
            "read",
            "remove",
            middle.id,
            0,
            0,
            processed=[middle.id],
            changed=[middle.id],
            details={
                str(middle.id): {
                    "type": "stream",
                    "stream_id": channel.id,
                    "topic": "Middle",
                    "unmuted_stream_msg": True,
                }
            },
        )
        request(
            API,
            upstream,
            "starred",
            "remove",
            "first_unread",
            0,
            0,
            processed=[middle.id],
            changed=[middle.id],
        )
        request(WEB, fallback, "starred", "remove", middle.id, 1, 1, include=False, status=400)
        assert {row.message_id: int(row.flags) for row in owned} == {
            first.id: read,
            middle.id: DEFAULT_HISTORICAL_FLAGS & ~read,
            last.id: read | star,
        }
        dm_narrow: list[dict[str, object]] = [{"operator": "dm", "operand": [admin.id]}]
        request(
            API,
            upstream,
            "starred",
            "add",
            direct.id,
            0,
            0,
            processed=[direct.id],
            changed=[direct.id],
            narrow=dm_narrow,
        )
        direct_receipt.refresh_from_db()
        assert int(direct_receipt.flags) == direct_flags | star
        request(
            WEB,
            upstream,
            "starred",
            "remove",
            direct.id,
            0,
            0,
            processed=[direct.id],
            changed=[direct.id],
            narrow=dm_narrow,
        )
        direct_receipt.refresh_from_db()
        assert int(direct_receipt.flags) == direct_flags
        samples = [
            request(
                API if iteration % 2 == 0 else WEB,
                upstream,
                "hide_link_previews",
                "add" if iteration % 2 == 0 else "remove",
                first.id,
                0,
                0,
                processed=[first.id],
                changed=[first.id],
            )
            for iteration in range(6)
        ]
        verify_stats()
        events.assert_empty()
        return median(samples[2:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, bodies = bodies, []
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert bodies == reference
        quota = counter.sample()
        assert proxy.request("POST", member.host, member.basic, API)[0] == 502
        assert counter.sample().arrival == quota.arrival
        proxy.disable_route(ROUTES)
        ready()
        request(
            WEB,
            proxy.django_address,
            "hide_link_previews",
            "remove",
            first.id,
            0,
            0,
            processed=[first.id],
            changed=[],
        )
        counter.verify_total(31)
        activity.assert_empty()
        events.assert_empty()
        assert events.count == 29
        print(
            f"{proxy.requests} narrow flag TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered owner events"
        )
        print(f"Median warmed narrow flag POST: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        restore_stats()
        Message.objects.filter(id__in=[*ids, direct.id]).delete()
        channel.delete()
        Recipient.objects.filter(id=channel_recipient).delete()

# ruff: noqa: INP001
"""Rehearse transactional message flags and private events on both aliases."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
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

    from zerver.lib.streams import create_stream_if_needed
    from zerver.lib.user_message import DEFAULT_HISTORICAL_FLAGS
    from zerver.models import Message, NamedUserGroup, Recipient, UserMessage
    from zerver.models.clients import get_client

    realm = admin.user.realm
    client = get_client("website")
    nobody = NamedUserGroup.objects.get(realm=realm, name="role:nobody", is_system_group=True)
    public, _ = create_stream_if_needed(realm, "Stage three flag history")
    restricted, _ = create_stream_if_needed(
        realm,
        "Stage three flag private history",
        invite_only=True,
        history_public_to_subscribers=False,
        can_subscribe_group=nobody,
        can_add_subscribers_group=nobody,
    )
    existing_mask = int(UserMessage.flags.mentioned | UserMessage.flags.read)
    replies: list[dict[str, object]] = []

    def message(recipient: int | None) -> Message:
        assert recipient is not None
        return Message.objects.create(
            sender=admin.user,
            realm=realm,
            recipient_id=recipient,
            is_channel_message=True,
            subject="Flag proof",
            content="Original flag fixture message",
            rendered_content="<p>Original flag fixture message</p>",
            date_sent=timezone_now(),
            sending_client=client,
        )

    first, history, hidden = (
        message(channel.recipient_id) for channel in (public, public, restricted)
    )
    rows = UserMessage.objects.filter(
        user_profile=member.user, message_id__in=[first.id, history.id, hidden.id]
    )

    def request(
        path: str,
        upstream: str,
        flag: str,
        op: str,
        ids: list[int],
        *,
        status: int = 200,
        changed: list[int] | None = None,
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
                "ignored_because_not_subscribed_channels": [],
                "ignored_parameters_unsupported": ["extra"],
            }
        if changed is not None:
            notice = events.next()
            assert notice["users"] == [member.id]
            assert notice["event"] == {
                "type": "update_message_flags",
                "op": op,
                "operation": op,
                "flag": flag,
                "messages": changed,
                "all": False,
            }, notice["event"]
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
        events.assert_empty()
        return median(timings[2:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, replies = replies, []
        with rust_http_service(environment) as port:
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
        counters[member.id].verify_total(29)
        events.assert_empty()
        activity.assert_empty()
        assert events.count == 23
        print(
            f"{proxy.requests} flag TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered owner events"
        )
        print(
            f"Median collapse POST over four warmed samples: Django {django_ms:.2f} ms, "
            f"Rust {rust_ms:.2f} ms"
        )
    finally:
        Message.objects.filter(id__in=[first.id, history.id, hidden.id]).delete()
        recipients = [public.recipient_id, restricted.recipient_id]
        public.delete()
        restricted.delete()
        Recipient.objects.filter(id__in=recipients).delete()

# ruff: noqa: INP001
"""Replay message history access and filtering with a private TLS proxy."""

from __future__ import annotations

import json
from datetime import timedelta
from statistics import median
from time import perf_counter, time

from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/messages"
WEB = "/json/messages"
MAP = "message-history-map.conf"
ROUTES = "message-history-routes.conf"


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
    from zerver.models import Message, NamedUserGroup, Recipient, Subscription, UserMessage
    from zerver.models.clients import get_client

    realm = admin.user.realm
    original_policy = realm.message_edit_history_visibility_policy
    nobody = NamedUserGroup.objects.get(realm=realm, name="role:nobody", is_system_group=True)
    public, _ = create_stream_if_needed(realm, "Stage three edit history public")
    restricted, _ = create_stream_if_needed(
        realm,
        "Stage three edit history private",
        invite_only=True,
        history_public_to_subscribers=False,
        can_subscribe_group=nobody,
        can_add_subscribers_group=nobody,
    )
    Subscription.objects.create(
        user_profile=admin.user,
        recipient_id=restricted.recipient_id,
        active=True,
        is_user_active=True,
    )
    client = get_client("website")
    now = timezone_now()

    def message(recipient_id: int | None, entries: list[dict[str, object]]) -> Message:
        assert recipient_id is not None
        return Message.objects.create(
            sender=admin.user,
            realm=realm,
            recipient_id=recipient_id,
            is_channel_message=True,
            subject="",
            content="Current text",
            rendered_content="<p>Current text</p>",
            date_sent=now - timedelta(minutes=5),
            last_edit_time=now if entries else None,
            edit_history=json.dumps(entries) if entries else None,
            sending_client=client,
        )

    changed = {"user_id": admin.id, "timestamp": int(now.timestamp())}
    old_text = {"prev_content": "Original text", "prev_rendered_content": "<p>Original text</p>"}
    move = {"prev_topic": "First topic", "topic": ""}
    plain = message(public.recipient_id, [])
    moved = message(public.recipient_id, [{**changed, **move}])
    combined = message(public.recipient_id, [{**changed, **move, **old_text}])
    private = message(restricted.recipient_id, [])
    UserMessage.objects.create(user_profile=admin.user, message=private, flags=1)

    def request(
        path: str,
        id: int,
        upstream: str,
        *,
        actor: Actor = admin,
        empty_topic: bool = False,
        status: int = 200,
        method: str = "GET",
    ) -> tuple[dict[str, object], float]:
        headers = actor.basic if path == API else actor.web
        counter = counters[actor.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            method,
            actor.host,
            headers,
            f"{path}/{id}/history?allow_empty_topic_name={json.dumps(empty_topic)}&client=website&extra=1",
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="get_message_edit_history",
            since=since,
            label=path,
        )
        if method == "HEAD":
            assert response[1] == b""
            return {}, elapsed
        reply = json.loads(response[1])
        if status == 200:
            assert reply["ignored_parameters_unsupported"] == ["extra"]
        return reply, elapsed

    def policy(value: int) -> None:
        realm.message_edit_history_visibility_policy = value
        realm.save(update_fields=["message_edit_history_visibility_policy"])

    def replay(upstream: str, fallback: str) -> tuple[list[dict[str, object]], float]:
        policy(1)
        replies = [
            request(API, plain.id, upstream, actor=member)[0],
            request(WEB, plain.id, upstream, empty_topic=True)[0],
            request(API, moved.id, upstream)[0],
            request(WEB, private.id, upstream)[0],
            request(API, private.id, upstream, actor=member, status=400)[0],
            request(WEB, 0, upstream, status=400)[0],
            request(WEB, combined.id, fallback)[0],
            request(API, plain.id, upstream, method="HEAD")[0],
        ]
        assert replies[0]["message_history"][0]["topic"] == "general chat"
        assert replies[1]["message_history"][0]["topic"] == ""
        assert "content_html_diff" in replies[6]["message_history"][1]
        timings = [
            request(API, id, upstream)[1]
            for id in (plain.id, moved.id, plain.id, moved.id, plain.id, moved.id)
        ]
        policy(2)
        moves = request(WEB, combined.id, upstream, empty_topic=True)[0]
        assert all("content" not in entry for entry in moves["message_history"])
        replies.append(moves)
        policy(3)
        replies.append(request(API, 0, upstream, status=400)[0])
        events.assert_empty()
        return replies, median(timings[2:])

    def ready(upstream: str) -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            response, peer = proxy.observe("GET", admin.host, {}, f"{API}/{plain.id}/history")
            consecutive = consecutive + 1 if (response[0], peer) == (401, upstream) else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    try:
        ready(proxy.django_address)
        expected, django_ms = replay(proxy.django_address, proxy.django_address)
        listener = {
            name: value
            for name, value in environment.items()
            if name != "ZULIP_RUST_WEB_POST_SCHEME"
        }
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            actual, rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert actual == expected

        before = counters[admin.id].sample()
        assert proxy.request("GET", admin.host, admin.basic, f"{API}/{plain.id}/history")[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready(proxy.django_address)
        policy(1)
        request(WEB, plain.id, proxy.django_address)
        activity.assert_empty()
        counters[admin.id].verify_total(29)
        counters[member.id].verify_total(4)
        print(
            f"{proxy.requests} history TLS requests, {activity.count} quota charges and activities"
        )
        print(
            f"Median history GET over four warmed samples: Django {django_ms:.2f} ms, "
            f"Rust {rust_ms:.2f} ms"
        )
    finally:
        policy(original_policy)
        Message.objects.filter(id__in=[plain.id, moved.id, combined.id, private.id]).delete()
        recipient_ids = [public.recipient_id, restricted.recipient_id]
        public.delete()
        restricted.delete()
        Recipient.objects.filter(id__in=recipient_ids).delete()

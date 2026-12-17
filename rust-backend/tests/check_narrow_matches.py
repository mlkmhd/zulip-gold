# ruff: noqa: INP001
"""Compare receipt-scoped message narrow matching on the API and web aliases."""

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

API = "/api/v1/messages/matches_narrow"
WEB = "/json/messages/matches_narrow"
MAP = "message-narrow-matches-map.conf"
ROUTES = "message-narrow-matches-routes.conf"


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
    from zerver.models import Message, NamedUserGroup, Reaction, Recipient, UserMessage, UserTopic
    from zerver.models.clients import get_client

    realm = admin.user.realm
    nobody = NamedUserGroup.objects.get(realm=realm, name="role:nobody", is_system_group=True)
    public, _ = create_stream_if_needed(realm, "Stage three narrow matches")
    private, _ = create_stream_if_needed(
        realm,
        "Stage three hidden narrow matches",
        invite_only=True,
        history_public_to_subscribers=False,
        can_subscribe_group=nobody,
        can_add_subscribers_group=nobody,
    )
    reply = (
        '<p><a class="message-reply-link" href="/#narrow/dm/12">'
        '<strong class="message-reply-sender" dir="auto">Iago</strong>'
        '<span class="message-reply-excerpt" dir="auto">Prior reply</span></a></p>'
    )

    def message(recipient: int | None, topic: str, *, link: bool = False) -> Message:
        return Message.objects.create(
            sender=admin.user,
            realm=realm,
            recipient_id=recipient,
            is_channel_message=True,
            subject=topic,
            content="Original narrow proof",
            rendered_content=reply if link else "<p>Original narrow proof</p>",
            rendered_content_version=1,
            date_sent=timezone_now(),
            sending_client=get_client("website"),
            has_link=link,
        )

    first = message(public.recipient_id, "Alpha & <topic>", link=True)
    empty = message(public.recipient_id, "")
    historical = message(public.recipient_id, "Alpha & <topic>")
    hidden = message(private.recipient_id, "Alpha & <topic>")
    ids = [historical.id, hidden.id, empty.id, first.id, first.id]
    UserMessage.objects.create(
        user_profile=member.user,
        message=first,
        flags=UserMessage.flags.read
        | UserMessage.flags.starred
        | UserMessage.flags.topic_wildcard_mentioned,
    )
    UserMessage.objects.create(user_profile=member.user, message=empty, flags=0)
    # A receipt left over after leaving protected history must not grant access.
    UserMessage.objects.create(user_profile=member.user, message=hidden, flags=0)
    Reaction.objects.create(
        message=first,
        user_profile=admin.user,
        emoji_name="car",
        emoji_code="1f697",
        reaction_type="unicode_emoji",
    )
    UserTopic.objects.create(
        user_profile=member.user,
        stream=public,
        recipient_id=public.recipient_id,
        topic_name="alpha & <topic>",
        visibility_policy=UserTopic.VisibilityPolicy.FOLLOWED,
    )
    replies: list[dict[str, object]] = []
    counter = counters[member.id]

    def request(
        base: str,
        upstream: str,
        narrow: list[object],
        *,
        requested: list[int] = ids,
        client: str = "website",
        method: str = "GET",
        status: int = 200,
    ) -> tuple[dict[str, object], float]:
        auth = member.basic if base == API else member.web
        query = urlencode(
            {
                "client": client,
                "extra": 1,
                "msg_ids": json.dumps(requested),
                "narrow": json.dumps(narrow),
            }
        )
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(method, member.host, auth, f"{base}?{query}")
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1], narrow)
        counter.record_allowed(before, response, base, status=status)
        activity.expect(
            user_id=member.id,
            client_id=get_client(client).id,
            query="messages_in_narrow_backend",
            since=since,
            label=base,
        )
        if method == "HEAD":
            assert response[1] == b""
            return {}, elapsed
        body = json.loads(response[1])
        replies.append(body)
        if status == 200:
            assert body["ignored_parameters_unsupported"] == ["extra"]
        return body, elapsed

    def ready(upstream: str) -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            response, peer = proxy.observe("GET", member.host, {}, API)
            consecutive = consecutive + 1 if (response[0], peer) == (401, upstream) else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        response, _ = request(API, upstream, [])
        assert set(response["messages"]) == {str(first.id), str(empty.id)}
        assert response["messages"][str(first.id)] == {
            "match_content": reply,
            "match_subject": "Alpha &amp; &lt;topic&gt;",
        }
        narrow = [
            ["stream", public.name.lower()],
            {"operator": "topic", "operand": "alpha & <topic>"},
            {"operator": "is", "operand": "followed"},
        ]
        response, _ = request(WEB, upstream, narrow, client="ZulipFlutter")
        assert response["messages"] == {
            str(first.id): {
                "match_content": '<p><a href="/#narrow/dm/12">Iago · Prior reply</a></p>',
                "match_subject": "Alpha &amp; &lt;topic&gt;",
            }
        }
        narrow = [
            {"operator": "sender", "operand": admin.id},
            {"operator": "channel", "operand": public.id},
            {"operator": "is", "operand": "mentioned"},
            {"operator": "is", "operand": "starred"},
            {"operator": "has", "operand": "reaction"},
            {"operator": "has", "operand": "link"},
        ]
        response, _ = request(API, upstream, narrow)
        assert list(response["messages"]) == [str(first.id)]
        response, _ = request(WEB, upstream, [["topic", "general chat"]])
        assert list(response["messages"]) == [str(empty.id)]
        response, _ = request(
            API, upstream, [{"operator": "is", "operand": "unread", "negated": True}]
        )
        assert list(response["messages"]) == [str(first.id)]
        response, _ = request(API, upstream, [{"operator": "id", "operand": str(first.id)}])
        assert list(response["messages"]) == [str(first.id)]
        request(WEB, fallback, [["search", "synthetic"]], requested=[])
        request(API, fallback, [{"operator": "channel", "operand": 2147483647}], status=400)
        request(API, upstream, [], method="HEAD")
        samples = [request(API, upstream, [["streams", "public"]])[1] for _ in range(6)]
        return median(samples[2:])

    try:
        ready(proxy.django_address)
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, replies = replies, []
        listener = {
            name: value
            for name, value in environment.items()
            if name != "ZULIP_RUST_WEB_POST_SCHEME"
        }
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert replies == reference
        before = counter.sample()
        assert proxy.request("GET", member.host, member.basic, API)[0] == 502
        assert counter.sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready(proxy.django_address)
        request(WEB, proxy.django_address, [])
        counter.verify_total(31)
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} narrow match TLS requests, {activity.count} quota charges and activities"
        )
        print(f"Median warmed match GET: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        Message.objects.filter(id__in=ids).delete()
        for channel in (public, private):
            recipient = channel.recipient_id
            channel.delete()
            Recipient.objects.filter(id=recipient).delete()

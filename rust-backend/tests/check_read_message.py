# ruff: noqa: INP001
"""Rehearse authorized single-message responses across Django and the Rust listener."""

from __future__ import annotations

import json
from datetime import timedelta
from pathlib import Path
from statistics import median
from time import perf_counter, time

from check_bot_reads import avatar_settings
from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/messages"
WEB = "/json/messages"
MAP = "message-read-one-map.conf"
ROUTES = "message-read-one-routes.conf"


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
    from zerver.models import (
        Message,
        NamedUserGroup,
        Reaction,
        Recipient,
        SubMessage,
        Subscription,
        UserMessage,
    )
    from zerver.models.clients import get_client
    from zerver.models.realms import MessageEditHistoryVisibilityPolicyEnum
    from zerver.models.recipients import (
        get_direct_message_group,
        get_or_create_direct_message_group,
    )

    realm = admin.user.realm
    history_policy = realm.message_edit_history_visibility_policy
    rendered_reply = (
        '<p><a class="message-reply-link" href="/#narrow/dm/12">'
        '<strong class="message-reply-sender" dir="auto">Iago</strong>'
        '<span class="message-reply-excerpt" dir="auto">Prior reply</span></a></p>'
    )
    now = timezone_now()
    nobody = NamedUserGroup.objects.get(realm=realm, name="role:nobody", is_system_group=True)
    public, _ = create_stream_if_needed(realm, "Stage three single message")
    private, _ = create_stream_if_needed(
        realm,
        "Stage three private single message",
        invite_only=True,
        history_public_to_subscribers=False,
        can_subscribe_group=nobody,
        can_add_subscribers_group=nobody,
    )
    Subscription.objects.create(
        user_profile=admin.user, recipient_id=private.recipient_id, active=True, is_user_active=True
    )
    original_group = get_direct_message_group([admin.id, member.id])
    direct_group = get_or_create_direct_message_group([admin.id, member.id])
    avatar_dir = Path(environment["ZULIP_RUST_DJANGO_SECRET_KEY_FILE"]).parent / "avatar"
    avatar_settings(avatar_dir)
    listener = {
        name: value for name, value in environment.items() if name != "ZULIP_RUST_WEB_POST_SCHEME"
    }
    listener["ZULIP_RUST_OWN_PROFILE_PILOT_DIR"] = str(avatar_dir)

    def message(
        recipient: int | None, channel: bool, *, edited: bool = False, topic: str = ""
    ) -> Message:
        return Message.objects.create(
            sender=admin.user,
            realm=realm,
            recipient_id=recipient,
            is_channel_message=channel,
            subject=topic,
            content="Original **proof**",
            rendered_content="<p>Original <strong>proof</strong></p>",
            rendered_content_version=1,
            date_sent=now - timedelta(seconds=20) if edited else now,
            last_edit_time=now if edited else None,
            edit_history=json.dumps(
                [
                    {
                        "user_id": admin.id,
                        "timestamp": int(now.timestamp()),
                        "prev_topic": "Proof",
                        "topic": "✔ Proof",
                    },
                    {
                        "user_id": admin.id,
                        "timestamp": int(now.timestamp()) - 1,
                        "prev_topic": "",
                        "topic": "Proof",
                    },
                    {
                        "user_id": admin.id,
                        "timestamp": int(now.timestamp()) - 2,
                        "prev_content": "Previous plain text",
                        "prev_rendered_content": rendered_reply,
                        "prev_rendered_content_version": 1,
                    },
                ]
            )
            if edited
            else None,
            sending_client=get_client("website"),
        )

    visible = message(public.recipient_id, True)
    hidden = message(private.recipient_id, True)
    edited = message(public.recipient_id, True, edited=True, topic="✔ Proof")
    file_topic = message(public.recipient_id, True, topic="file:///tmp/stage-three-proof")
    linked = message(
        public.recipient_id, True, topic="See #D432, zulip-mobile#23 and example.org/news"
    )
    dm = message(direct_group.recipient_id, False)
    UserMessage.objects.create(user_profile=admin.user, message=hidden, flags=1)
    UserMessage.objects.create(
        user_profile=member.user,
        message=dm,
        flags=UserMessage.flags.is_private | UserMessage.flags.starred,
    )
    Reaction.objects.create(
        user_profile=member.user,
        message=visible,
        emoji_name="car",
        emoji_code="1f697",
        reaction_type="unicode_emoji",
    )
    SubMessage.objects.create(
        sender=admin.user, message=visible, msg_type="proof", content='{"synthetic":true}'
    )
    replies: list[dict[str, object]] = []

    def request(
        path: str,
        id: int,
        upstream: str,
        *,
        viewer: Actor = member,
        status: int = 200,
        method: str = "GET",
        query: str = "",
        client_name: str = "website",
    ) -> tuple[dict[str, object], float]:
        auth = viewer.basic if path == API else viewer.web
        counter = counters[viewer.id]
        before = counter.sample()
        since = int(time())
        begin = perf_counter()
        response, peer = proxy.observe(
            method, viewer.host, auth, f"{path}/{id}?client={client_name}&extra=1{query}"
        )
        elapsed = (perf_counter() - begin) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        activity.expect(
            user_id=viewer.id,
            client_id=get_client(client_name).id,
            query="json_fetch_raw_message",
            since=since,
            label=path,
        )
        if method == "HEAD":
            assert response[1] == b""
            return {}, elapsed
        reply = json.loads(response[1])
        replies.append(reply)
        if status == 200:
            assert reply["ignored_parameters_unsupported"] == ["extra"]
        return reply, elapsed

    def ready(upstream: str) -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            response, peer = proxy.observe("GET", member.host, {}, f"{API}/{visible.id}")
            consecutive = consecutive + 1 if (response[0], peer) == (401, upstream) else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    def set_policy(policy: MessageEditHistoryVisibilityPolicyEnum) -> None:
        realm.message_edit_history_visibility_policy = policy.value
        realm.save(update_fields=["message_edit_history_visibility_policy"])

    def replay(upstream: str, fallback: str) -> float:
        set_policy(MessageEditHistoryVisibilityPolicyEnum.all)
        normal, _ = request(API, visible.id, upstream)
        assert normal["message"]["subject"] == "general chat"
        assert normal["message"]["flags"] == ["read", "historical"]
        assert normal["message"]["reactions"][0]["emoji_name"] == "car"
        assert normal["message"]["submessages"][0]["msg_type"] == "proof"
        assert normal["raw_content"] == visible.content
        raw, _ = request(
            WEB, visible.id, upstream, query="&apply_markdown=false&allow_empty_topic_name=true"
        )
        assert raw["message"]["subject"] == ""
        assert raw["message"]["content"] == raw["raw_content"]
        topic, _ = request(API, linked.id, upstream)
        assert topic["message"]["topic_links"] == [
            {"text": "#D432", "url": "https://github.com/zulip/zulip-desktop/pull/432"},
            {"text": "zulip-mobile#23", "url": "https://github.com/zulip/zulip-mobile/pull/23"},
            {"text": "example.org/news", "url": "https://example.org/news"},
        ]
        peer, _ = request(API, dm.id, upstream)
        assert peer["message"]["flags"] == ["starred"]
        assert [user["id"] for user in peer["message"]["display_recipient"]] == sorted(
            [admin.id, member.id]
        )
        request(WEB, hidden.id, upstream, viewer=admin)
        rejected, _ = request(API, hidden.id, upstream, status=400)
        assert rejected["msg"] == "Invalid message(s)"
        assert request(WEB, 0, upstream, status=400)[0] == rejected
        request(API, visible.id, upstream, method="HEAD")
        changed, _ = request(WEB, edited.id, upstream, client_name="ZulipFlutter")
        changed = changed["message"]
        assert changed["last_moved_timestamp"] == int(now.timestamp()) - 1
        assert changed["last_edit_timestamp"] == int(now.timestamp()) - 2
        edits = changed["edit_history"]
        assert edits[1]["prev_topic"] == "general chat"
        prior = edits[2]
        assert "prev_rendered_content_version" not in prior
        assert (
            prior["prev_rendered_content"]
            == '<p><a href="/#narrow/dm/12">Iago · Prior reply</a></p>'
        )
        set_policy(MessageEditHistoryVisibilityPolicyEnum.moves)
        moves, _ = request(API, edited.id, upstream, query="&allow_empty_topic_name=true")
        assert moves["message"]["edit_history"] == [edits[0], {**edits[1], "prev_topic": ""}]
        set_policy(MessageEditHistoryVisibilityPolicyEnum.none)
        protected, _ = request(WEB, edited.id, upstream)
        assert "edit_history" not in protected["message"]
        assert protected["message"]["last_edit_timestamp"] == int(now.timestamp()) - 2
        request(API, file_topic.id, fallback)
        timings = [request(API, visible.id, upstream)[1] for _ in range(6)]
        return median(timings[2:])

    try:
        ready(proxy.django_address)
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, replies = replies, []
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert replies == reference
        before = counters[member.id].sample()
        assert proxy.request("GET", member.host, member.basic, f"{API}/{visible.id}")[0] == 502
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready(proxy.django_address)
        request(WEB, visible.id, proxy.django_address)
        activity.assert_empty()
        events.assert_empty()
        counters[member.id].verify_total(35)
        counters[admin.id].verify_total(2)
        print(
            f"{proxy.requests} single message TLS requests, {activity.count} quota charges and activities"
        )
        print(
            f"Median warmed GET over four samples: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms"
        )
    finally:
        realm.message_edit_history_visibility_policy = history_policy
        realm.save(update_fields=["message_edit_history_visibility_policy"])
        Message.objects.filter(
            id__in=[visible.id, hidden.id, edited.id, file_topic.id, linked.id, dm.id]
        ).delete()
        recipient_ids = [public.recipient_id, private.recipient_id]
        public.delete()
        private.delete()
        if original_group is None:
            recipient_ids.append(direct_group.recipient_id)
            direct_group.delete()
        Recipient.objects.filter(id__in=recipient_ids).delete()

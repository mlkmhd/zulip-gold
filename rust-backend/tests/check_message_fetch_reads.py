# ruff: noqa: INP001
"""Compare receipt-scoped message pages across the API and signed-session aliases."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_bot_reads import avatar_settings
from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/messages"
WEB = "/json/messages"
MAP = "message-fetch-read-map.conf"
ROUTES = "message-fetch-read-routes.conf"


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

    from zerver.lib.streams import create_stream_if_needed
    from zerver.models import (
        DirectMessageGroup,
        Message,
        NamedUserGroup,
        Recipient,
        Subscription,
        UserMessage,
        UserProfile,
        UserTopic,
    )
    from zerver.models.clients import get_client
    from zerver.models.recipients import (
        get_direct_message_group_hash,
        get_or_create_direct_message_group,
    )

    realm = admin.user.realm
    initial_cutoff = realm.first_visible_message_id
    client = get_client("website")
    nobody = NamedUserGroup.objects.get(realm=realm, name="role:nobody", is_system_group=True)
    public, _ = create_stream_if_needed(realm, "Stage three message pages")
    private, _ = create_stream_if_needed(
        realm,
        "Stage three protected message pages",
        invite_only=True,
        history_public_to_subscribers=False,
        can_add_subscribers_group=nobody,
        can_subscribe_group=nobody,
    )
    avatar_dir = Path(environment["ZULIP_RUST_DJANGO_SECRET_KEY_FILE"]).parent / "avatar"
    avatar_settings(avatar_dir)
    listener = {
        name: value for name, value in environment.items() if name != "ZULIP_RUST_WEB_POST_SCHEME"
    }
    listener["ZULIP_RUST_OWN_PROFILE_PILOT_DIR"] = str(avatar_dir)

    def message(recipient: int | None, subject: str) -> Message:
        return Message.objects.create(
            sender=admin.user,
            realm=realm,
            recipient_id=recipient,
            is_channel_message=True,
            subject=subject,
            content="Original page **proof**",
            rendered_content="<p>Original page <strong>proof</strong></p>",
            rendered_content_version=1,
            date_sent=timezone_now(),
            sending_client=client,
        )

    earlier, first, middle, last, historical = [
        message(public.recipient_id, topic)
        for topic in ("Earlier", "First", "Middle", "", "Historical")
    ]
    hidden = message(private.recipient_id, "Hidden")
    all_ids = [item.id for item in (earlier, first, middle, last, historical, hidden)]
    recipient = get_or_create_direct_message_group([admin.id, member.id]).recipient_id
    direct_ids = [message(recipient, Message.DM_TOPIC).id for _ in range(2)]
    Message.objects.filter(id__in=direct_ids).update(is_channel_message=False)
    direct_receipts = UserMessage.objects.filter(
        user_profile=member.user, message_id__in=direct_ids
    )
    UserMessage.objects.create(user_profile=member.user, message=earlier, flags=0)
    UserMessage.objects.create(
        user_profile=member.user, message=first, flags=UserMessage.flags.read
    )
    UserMessage.objects.create(user_profile=member.user, message=last, flags=0)
    UserMessage.objects.create(
        user_profile=member.user,
        message=middle,
        flags=UserMessage.flags.starred | UserMessage.flags.topic_wildcard_mentioned,
    )
    # A receipt left over after leaving protected history must not grant access.
    UserMessage.objects.create(user_profile=member.user, message=hidden, flags=0)
    prior_unread = list(
        UserMessage.objects.filter(
            user_profile=member.user,
            message_id__lt=first.id,
            flags__andz=UserMessage.flags.read.mask,
        )
    )
    UserMessage.objects.filter(id__in=[row.id for row in prior_unread]).update(
        flags=F("flags").bitor(UserMessage.flags.read)
    )
    Subscription.objects.create(
        user_profile=member.user,
        recipient_id=public.recipient_id,
        active=True,
        is_user_active=True,
        is_muted=True,
    )
    muted = UserTopic.objects.create(
        user_profile=member.user,
        stream=public,
        recipient_id=public.recipient_id,
        topic_name="mIdDlE",
        visibility_policy=UserTopic.VisibilityPolicy.MUTED,
    )
    followed = UserTopic.objects.create(
        user_profile=member.user,
        stream=public,
        recipient_id=public.recipient_id,
        topic_name="",
        visibility_policy=UserTopic.VisibilityPolicy.FOLLOWED,
    )
    realm.first_visible_message_id = first.id
    realm.save(update_fields=["first_visible_message_id"])
    bodies: list[dict[str, object]] = []
    counter = counters[member.id]

    def request(
        base: str,
        upstream: str,
        params: dict[str, int | str],
        *,
        method: str = "GET",
        status: int = 200,
    ) -> tuple[dict[str, object], float]:
        auth = member.basic if base == API else member.web
        query = urlencode({"client": "website", "extra": 1, **params})
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(method, member.host, auth, f"{base}?{query}")
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1], params)
        counter.record_allowed(before, response, base, status=status)
        activity.expect(
            user_id=member.id,
            client_id=client.id,
            query="get_messages_backend",
            since=since,
            label=base,
        )
        if method == "HEAD":
            assert response[1] == b""
            return {}, elapsed
        payload = json.loads(response[1])
        bodies.append(payload)
        if status == 200:
            assert payload["ignored_parameters_unsupported"] == ["extra"]
        return payload, elapsed

    def ready(upstream: str) -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            response, peer = proxy.observe("GET", member.host, {}, API)
            consecutive = consecutive + 1 if (response[0], peer) == (401, upstream) else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    def ids(payload: dict[str, object]) -> list[int]:
        return [message["id"] for message in payload["messages"]]

    def replay(upstream: str, fallback: str) -> float:
        explicit = json.dumps(
            [last.id, first.id, hidden.id, historical.id, earlier.id, middle.id, first.id]
        )
        data, _ = request(
            API,
            upstream,
            {
                "message_ids": explicit,
                "apply_markdown": "false",
                "client_gravatar": "false",
                "allow_empty_topic_name": "true",
            },
        )
        assert ids(data) == [first.id, middle.id, last.id]
        assert "anchor" not in data and not data["history_limited"]
        assert not any(data[field] for field in ("found_anchor", "found_oldest", "found_newest"))
        items = data["messages"]
        assert (
            items[0]["content"] == first.content and items[0]["content_type"] == "text/x-markdown"
        )
        assert items[1]["flags"] == ["starred", "topic_wildcard_mentioned", "wildcard_mentioned"]
        assert items[2]["subject"] == ""

        data, _ = request(WEB, upstream, {"anchor": middle.id, "num_before": 1, "num_after": 1})
        assert ids(data) == [first.id, middle.id, last.id]
        assert data["found_anchor"] and not data["found_oldest"] and not data["found_newest"]
        assert data["messages"][2]["subject"] == "general chat"

        data, _ = request(
            WEB, upstream, {"anchor": middle.id, "num_before": 2, "include_anchor": "false"}
        )
        assert ids(data) == [first.id]
        assert not data["found_anchor"] and data["found_oldest"] and data["history_limited"]

        data, _ = request(API, upstream, {"anchor": "newest", "num_before": 10, "num_after": 2})
        assert ids(data) == [first.id, middle.id, last.id]
        assert data["found_oldest"] and data["found_newest"] and data["history_limited"]

        data, _ = request(WEB, upstream, {"anchor": "oldest", "num_after": 2})
        assert data["found_oldest"] and data["anchor"] == 0

        data, _ = request(
            WEB, upstream, {"anchor": middle.id, "include_anchor": "false", "narrow": "[]"}
        )
        assert ids(data) == [middle.id] and data["found_anchor"]
        request(API, fallback, {"message_ids": explicit, "anchor": "newest"}, status=400)
        topical, _ = request(
            WEB, upstream, {"message_ids": explicit, "narrow": json.dumps([["topic", "Middle"]])}
        )
        assert ids(topical) == [middle.id]
        channel = json.dumps([{"operator": "channel", "operand": public.id}])
        history, _ = request(API, upstream, {"message_ids": explicit, "narrow": channel})
        assert ids(history) == [first.id, middle.id, last.id, historical.id]
        assert history["messages"][-1]["flags"] == ["read", "historical"]
        window, _ = request(
            WEB,
            upstream,
            {
                "anchor": "newest",
                "num_before": 4,
                "narrow": json.dumps([["stream", public.name.lower()], ["topic", "general chat"]]),
            },
        )
        assert ids(window) == [last.id] and window["found_oldest"] and window["found_newest"]
        denied, _ = request(
            WEB,
            fallback,
            {
                "anchor": "newest",
                "num_before": 4,
                "narrow": json.dumps([["channel", private.name]]),
            },
        )
        assert ids(denied) == []
        muted.visibility_policy = UserTopic.VisibilityPolicy.INHERIT
        muted.save(update_fields=["visibility_policy"])
        try:
            scoped, _ = request(
                API, upstream, {"anchor": "first_unread", "num_after": 1, "narrow": channel}
            )
            assert scoped["anchor"] == middle.id and ids(scoped) == [middle.id, last.id]
        finally:
            muted.visibility_policy = UserTopic.VisibilityPolicy.MUTED
            muted.save(update_fields=["visibility_policy"])
        data, _ = request(
            API, upstream, {"anchor": "first_unread", "num_before": 1, "num_after": 1}
        )
        assert ids(data) == [middle.id, last.id] and data["anchor"] == last.id
        assert data["found_anchor"] and data["found_newest"]
        data, _ = request(
            WEB, upstream, {"anchor": "oldest", "use_first_unread_anchor": "true", "num_before": 1}
        )
        assert data["anchor"] == last.id
        followed.visibility_policy = UserTopic.VisibilityPolicy.MUTED
        followed.save(update_fields=["visibility_policy"])
        try:
            data, _ = request(WEB, upstream, {"anchor": "first_unread", "num_before": 1})
            assert ids(data) == [last.id] and data["anchor"] == 10_000_000_000_000_000
            assert not data["found_anchor"] and data["found_newest"]
        finally:
            followed.visibility_policy = UserTopic.VisibilityPolicy.FOLLOWED
            followed.save(update_fields=["visibility_policy"])
        request(API, upstream, {"anchor": "newest", "num_before": 2}, method="HEAD")
        samples = [
            request(API, upstream, {"anchor": "newest", "num_before": 2})[1] for _ in range(6)
        ]
        try:
            for i, id in enumerate(direct_ids):
                flags = UserMessage.flags.is_private | (UserMessage.flags.read if i == 0 else 0)
                UserMessage.objects.create(user_profile=member.user, message_id=id, flags=flags)
            params = {
                "anchor": "oldest",
                "num_after": 4,
                "narrow": json.dumps([{"operator": "dm", "operand": [admin.id]}]),
            }
            data, _ = request(API, upstream, params)
            assert ids(data) == direct_ids and data["found_newest"]
            data, _ = request(
                WEB,
                upstream,
                {
                    "anchor": "first_unread",
                    "num_before": 1,
                    "narrow": json.dumps(
                        [{"operator": "pm-with", "operand": [member.id, admin.id, admin.id]}]
                    ),
                },
            )
            assert ids(data) == direct_ids and data["anchor"] == direct_ids[-1]
            data, _ = request(
                WEB,
                upstream,
                {
                    "message_ids": json.dumps([*direct_ids, first.id]),
                    "narrow": params["narrow"],
                },
            )
            assert ids(data) == direct_ids
            request(API, upstream, params, method="HEAD")
            unused_group = list(
                UserProfile.objects.filter(
                    realm=realm,
                    is_active=True,
                    is_bot=False,
                    role=UserProfile.ROLE_MEMBER,
                ).values_list("id", flat=True)
            )
            assert not DirectMessageGroup.objects.filter(
                huddle_hash=get_direct_message_group_hash([member.id, *unused_group])
            ).exists()
            empty, _ = request(
                WEB,
                upstream,
                {
                    "anchor": "first_unread",
                    "num_before": 1,
                    "narrow": json.dumps([{"operator": "dm", "operand": unused_group}]),
                },
            )
            assert ids(empty) == [] and empty["found_oldest"] and empty["found_newest"]
            request(
                API,
                fallback,
                {
                    "anchor": "newest",
                    "num_before": 4,
                    "narrow": json.dumps([{"operator": "dm", "operand": [2147483647]}]),
                },
                status=400,
            )
        finally:
            direct_receipts.delete()
        return median(samples[2:])

    try:
        ready(proxy.django_address)
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, bodies = bodies, []
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert bodies == reference
        before = counter.sample()
        assert proxy.request("GET", member.host, member.basic, API)[0] == 502
        assert counter.sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready(proxy.django_address)
        request(WEB, proxy.django_address, {"anchor": "newest", "num_before": 2})
        counter.verify_total(57)
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} message page TLS requests, {activity.count} quota charges and activities"
        )
        print(f"Median warmed page GET: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        UserMessage.objects.bulk_update(prior_unread, ["flags"])
        realm.first_visible_message_id = initial_cutoff
        realm.save(update_fields=["first_visible_message_id"])
        Message.objects.filter(id__in=[*all_ids, *direct_ids]).delete()
        for channel in (public, private):
            recipient = channel.recipient_id
            channel.delete()
            Recipient.objects.filter(id=recipient).delete()

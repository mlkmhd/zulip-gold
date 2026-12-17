# ruff: noqa: INP001
"""Compare immediate sends, stored messages, cache entries and Tornado deliveries."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING, Any
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from django.conf import settings
from django.core.cache import cache
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import Stream

API = "/api/v1"
WEB = "/json"
MAP = "message-send-map.conf"
ROUTES = "message-fetch-read-routes.conf"
CACHE_FLAG = "ZULIP_RUST_MESSAGE_SEND_CACHE"


def cache_environment(stage: Path) -> dict[str, str]:
    from zerver.lib.cache import KEY_PREFIX, to_dict_cache_key_id
    from zerver.lib.emoji import emoji_codes_path
    from zerver.models import Realm

    realm = Realm.objects.get(string_id="zulip")
    sample = cache.make_key(KEY_PREFIX + to_dict_cache_key_id(0))
    return {
        CACHE_FLAG: json.dumps(
            {
                "address": settings.CACHES["default"]["LOCATION"],
                "prefix": sample.removesuffix("message_dict:0"),
                "offline_threshold_secs": settings.OFFLINE_THRESHOLD_SECS,
            }
        ),
        "ZULIP_RUST_MAX_MESSAGE_LENGTH": str(settings.MAX_MESSAGE_LENGTH),
        "ZULIP_RUST_CROSS_REALM_BOT_EMAILS": json.dumps(sorted(settings.CROSS_REALM_BOT_EMAILS)),
        "ZULIP_RUST_SCHEDULED_REALM_URLS": json.dumps({realm.id: realm.url}),
        "ZULIP_RUST_SCHEDULED_EMOJI_CODES_FILE": str(emoji_codes_path),
    }


def exercise(
    proxy: PrivateReadProxy,
    sender: Actor,
    peer: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from django.utils.timezone import now

    from zerver.lib.cache import cache_delete, cache_get, to_dict_cache_key_id
    from zerver.lib.streams import create_stream_if_needed
    from zerver.lib.topic_link_util import get_message_link_label
    from zerver.lib.url_encoding import encode_channel, encode_hash_component
    from zerver.lib.user_groups import SystemGroups
    from zerver.models import (
        AlertWord,
        Message,
        MutedUser,
        NamedUserGroup,
        Recipient,
        Subscription,
        UserMessage,
        UserPresence,
        UserProfile,
        UserTopic,
    )
    from zerver.models.alert_words import flush_realm_alert_words
    from zerver.models.clients import get_client

    recorded: dict[int, str] = {}
    bodies: list[dict[str, Any]] = []
    counter = counters[sender.id]
    requests = 0
    realm = sender.user.realm
    third = UserProfile.objects.get(realm=realm, delivery_email="othello@zulip.com")
    alerts = AlertWord.objects.filter(user_profile_id__in=[sender.id, peer.id, third.id])
    original_alerts = list(alerts)
    permission_group = realm.direct_message_permission_group_id
    initiator_group = realm.direct_message_initiator_group_id
    nobody = NamedUserGroup.objects.get(realm=realm, name=SystemGroups.NOBODY, is_system_group=True)
    muted = MutedUser.objects.filter(muted_user_id=sender.id)
    initial_muted = set(muted.values_list("user_profile_id", flat=True))
    email_notify = third.enable_offline_email_notifications
    third_presence = UserPresence.objects.filter(user_profile=third)
    original_presence = third_presence.first()
    auto_follow = sender.user.automatically_follow_topics_policy
    auto_unmute = sender.user.automatically_unmute_topics_in_muted_streams_policy
    channels: list[Stream] = []
    topic_events = 0

    def set_topic_policies(follow: int, unmute: int) -> None:
        sender.user.automatically_follow_topics_policy = follow
        sender.user.automatically_unmute_topics_in_muted_streams_policy = unmute
        sender.user.save(
            update_fields=[
                "automatically_follow_topics_policy",
                "automatically_unmute_topics_in_muted_streams_policy",
            ]
        )

    def set_presence(online: bool) -> None:
        UserPresence.objects.update_or_create(
            user_profile=third,
            defaults={"realm": realm, "last_active_time": now() if online else None},
        )

    def ready() -> None:
        calls = 0

        def serving() -> bool:
            nonlocal calls
            response = proxy.request(
                "POST",
                sender.host,
                {"Content-Type": "application/x-www-form-urlencoded"},
                f"{API}/messages",
                body=urlencode(
                    {"type": "direct", "content": "Readiness", "to": json.dumps([sender.id])}
                ),
            )
            calls = calls + 1 if response[0] == 401 else 0
            return calls == 3

        wait_until(serving, timeout=30)

    def request(
        base: str,
        upstream: str,
        content: str,
        *,
        sender_read: str | None = None,
        requested: list[int] | None = None,
        direct_address: str | None = None,
        client: str = "StageThree",
        status: int = 200,
        local: bool = False,
        idle: list[int] | None = None,
        channel: Stream | None = None,
        channel_address: str | None = None,
        topic: str = "",
        visibility: int | None = None,
        alerted: list[int] | None = None,
    ) -> float:
        nonlocal requests, topic_events
        path = f"{base}/messages?extra=1"
        headers = sender.basic if base == API else sender.web
        payload = {
            "type": "direct" if base == API else "private",
            "content": content,
            "client": client,
        }
        if requested is not None:
            payload["to"] = direct_address or json.dumps(requested)
        if channel is not None:
            payload.update(
                type="channel" if base == API else "stream",
                to=channel_address or str(channel.id),
                topic=topic,
            )
        if sender_read is not None:
            payload["read_by_sender"] = sender_read
        if local:
            payload.update(local_id="41.1", queue_id="private-queue")
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer_address = proxy.observe(
            "POST",
            sender.host,
            {
                **headers,
                "Content-Type": "application/x-www-form-urlencoded"
                + ("; charset=UTF-8" if base == WEB else ""),
            },
            path,
            body=urlencode(payload),
        )
        elapsed = (perf_counter() - start) * 1000
        if response[0] == 200:
            id = json.loads(response[1])["id"]
            recorded[id] = to_dict_cache_key_id(id)
        assert (response[0], peer_address) == (status, upstream), (response, peer_address)
        counter.record_allowed(before, response, path, status=status)
        requests += 1
        stored_client = client if base == API or client.startswith("Zulip") else "website"
        activity.expect(
            user_id=sender.id,
            client_id=get_client(stored_client).id,
            query="send_message_backend",
            since=since,
            label=path,
        )
        body = json.loads(response[1])
        if status != 200:
            bodies.append(body)
            events.assert_empty()
            return elapsed

        id = body.pop("id")
        row = Message.objects.select_related("recipient", "sending_client").get(id=id)
        assert row.sender_id == sender.id and row.realm_id == sender.user.realm_id
        assert row.content == content.rstrip().lstrip("\n")
        assert row.sending_client.name == stored_client
        assert row.rendered_content_version == 1
        assert not row.has_attachment and not row.has_image
        assert since <= row.date_sent.timestamp() <= time()
        url = body.pop("message_url")
        link = body.pop("message_link")
        if channel is None:
            assert row.recipient.type == Recipient.DIRECT_MESSAGE_GROUP
            assert row.subject == Message.DM_TOPIC and not row.is_channel_message
            users = sorted({sender.id, *(requested or [])})
            slug = ",".join(map(str, users))
            if len(users) >= 3:
                slug += "-group"
            assert url == f"{realm.url}/#narrow/dm/{slug}/near/{id}"
            assert link == url
        else:
            assert row.recipient_id == channel.recipient_id and row.is_channel_message
            assert row.subject == topic
            users = sorted([sender.id, peer.id, third.id])
            slug = encode_channel(channel.id, channel.name)
            assert (
                url
                == f"{realm.url}/#narrow/channel/{slug}/topic/{encode_hash_component(topic)}/near/{id}"
            )
            assert link == f"[{get_message_link_label(channel.name, topic, id)}]({url})"
            channel.refresh_from_db(fields=["first_message_id"])
            assert channel.first_message_id is not None and channel.first_message_id <= id
        expected_body: dict[str, object] = {
            "result": "success",
            "msg": "",
            "ignored_parameters_unsupported": ["extra"],
        }
        if visibility is not None:
            expected_body["automatic_new_visibility_policy"] = visibility
        assert body == expected_body

        related_events = []
        if visibility is not None:
            assert channel is not None
            mute_snapshot = events.next()
            assert mute_snapshot["users"] == [sender.id]
            assert mute_snapshot["event"]["type"] == "muted_topics"
            preference = events.next()
            assert preference["users"] == [sender.id]
            event = preference["event"]
            timestamp = event.pop("last_updated")
            assert since <= timestamp <= time()
            assert event == {
                "type": "user_topic",
                "stream_id": channel.id,
                "topic_name": topic,
                "visibility_policy": visibility,
            }
            stored_topic = UserTopic.objects.get(
                user_profile=sender.user, stream=channel, topic_name=topic
            )
            assert stored_topic.visibility_policy == visibility
            assert int(stored_topic.last_updated.timestamp()) == timestamp
            related_events = [mute_snapshot, preference]
            topic_events += len(related_events)

        packet = events.next()
        event = packet["event"]
        assert event["message"] == id
        message = event["message_dict"]
        assert message["id"] == id and message["timestamp"] == int(row.date_sent.timestamp())
        assert message["rendered_content"] == row.rendered_content
        assert message["client"] == stored_client
        assert sorted(user["id"] for user in packet["users"]) == users
        if idle is not None:
            assert event["presence_idle_user_ids"] == idle
        if local:
            assert (event["local_id"], event["sender_queue_id"]) == ("41.1", "private-queue")
        flags = UserMessage.objects.filter(message_id=id).values_list("user_profile_id", "flags")
        assert sorted(uid for uid, _ in flags) == users
        expected_read = json.loads(sender_read) if sender_read is not None else None
        if expected_read is None:
            expected_read = stored_client in {"website", "ZulipDesktop"}
        actual = flags.get(user_profile_id=sender.id)[1]
        assert bool(actual & int(UserMessage.flags.read)) == expected_read
        for recipient in packet["users"]:
            uid = recipient["id"]
            read = expected_read if uid == sender.id else muted.filter(user_profile_id=uid).exists()
            alert = uid in (alerted or [])
            expected_flags = (
                (int(UserMessage.flags.is_private) if channel is None else 0)
                | int(read)
                | (int(UserMessage.flags.has_alert_word) if alert else 0)
            )
            assert flags.get(user_profile_id=uid)[1] == expected_flags
            assert recipient["flags"] == (["read"] if read else []) + (
                ["has_alert_word"] if alert else []
            )
        cached = cache_get(recorded[id])
        assert isinstance(cached, bytes), type(cached)
        cache_dict = json.loads(cached)
        assert cache_dict["id"] == id and cache_dict["timestamp"] == message["timestamp"]
        assert cache_dict["rendered_content"] == row.rendered_content
        event["message"] = message["id"] = cache_dict["id"] = 0
        message["timestamp"] = cache_dict["timestamp"] = 0
        bodies.append(
            {
                "packet": packet,
                "cache": cache_dict,
                "related_events": related_events,
                "headers": {
                    name: response[2][name]
                    for name in ("Content-Type", "Content-Language", "Vary", "Cache-Control")
                },
            }
        )
        events.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        request(API, upstream, "\nFirst **self message**.  \n", requested=[sender.id], local=True)
        request(WEB, upstream, "Second `self message`.", requested=[sender.id])
        request(API, upstream, "Third self message.\n\n- A\n- B", requested=[sender.id, sender.id])
        request(WEB, upstream, "/me stayed here", sender_read="false", requested=[sender.id])
        request(API, upstream, "Fifth self message.", sender_read="true", requested=[sender.id])
        request(WEB, upstream, "Sixth self message.", client="ZulipDesktop", requested=[sender.id])
        request(API, fallback, "", requested=[sender.id], status=400)
        request(API, fallback, "Missing recipient.", status=400)
        request(WEB, fallback, "Empty recipients.", requested=[], status=400)
        request(WEB, upstream, "Other recipient.", requested=[peer.id], idle=[])
        request(API, upstream, "A direct message with three people.", requested=[third.id, peer.id])
        request(
            API,
            upstream,
            "A direct message by email.",
            requested=[peer.id],
            direct_address=peer.user.email.upper(),
        )
        request(
            WEB,
            upstream,
            "Comma-separated names.",
            requested=[third.id, peer.id],
            direct_address=f"{third.email}, {peer.user.email}",
        )
        request(
            API,
            upstream,
            "JSON email list.",
            requested=[peer.id],
            direct_address=json.dumps([peer.user.email, peer.user.email.upper()]),
        )
        request(
            WEB,
            fallback,
            "An unknown email recipient.",
            requested=[peer.id],
            direct_address="stage-three-no-account@example.invalid",
            status=400,
        )
        set_presence(False)
        request(
            WEB, upstream, "An idle participant.", requested=[third.id, peer.id], idle=[third.id]
        )
        set_presence(True)
        request(WEB, upstream, "A recent participant.", requested=[third.id, peer.id], idle=[])
        realm.direct_message_initiator_group_id = nobody.id
        realm.save(update_fields=["direct_message_initiator_group"])
        request(API, upstream, "An established conversation.", requested=[peer.id])
        realm.direct_message_initiator_group_id = initiator_group
        realm.direct_message_permission_group_id = nobody.id
        realm.save(
            update_fields=["direct_message_initiator_group", "direct_message_permission_group"]
        )
        request(WEB, fallback, "A disallowed conversation.", requested=[peer.id], status=400)
        realm.direct_message_permission_group_id = permission_group
        realm.save(update_fields=["direct_message_permission_group"])
        public, private = channels
        request(
            API, upstream, "First public channel message.", channel=public, topic="Planning [one]"
        )
        request(
            WEB, upstream, "Second public channel message.", channel=public, topic="Planning [one]"
        )
        request(
            WEB,
            upstream,
            "A private channel message.",
            channel=private,
            topic="Planning > two",
            local=True,
        )
        request(
            API,
            upstream,
            "Raw name.",
            channel=public,
            channel_address=f" {public.name.upper()} ",
            topic="Named recipient",
        )
        request(
            WEB,
            upstream,
            "JSON name.",
            channel=private,
            channel_address=json.dumps(private.name),
            topic="Named recipient",
        )
        request(
            API,
            upstream,
            "Singleton name list.",
            channel=public,
            channel_address=json.dumps([public.name.lower()]),
            topic="Named recipient",
        )
        request(
            WEB,
            fallback,
            "Invalid name.",
            channel=private,
            channel_address="Unlisted channel by name",
            topic="Named recipient",
            status=400,
        )
        request(API, upstream, "A channel message without a topic.", channel=public)
        subscription = Subscription.objects.filter(
            recipient_id=public.recipient_id, user_profile=third
        )
        subscription.update(email_notifications=True)
        set_presence(False)
        try:
            request(
                WEB,
                upstream,
                "An idle channel recipient.",
                channel=public,
                topic="Planning [one]",
                idle=[third.id],
            )
            muted_topic = UserTopic.objects.create(
                stream=public,
                recipient_id=public.recipient_id,
                user_profile=third,
                topic_name="Planning [one]",
                visibility_policy=UserTopic.VisibilityPolicy.MUTED,
            )
            try:
                request(
                    WEB,
                    upstream,
                    "A muted channel topic.",
                    channel=public,
                    topic="Planning [one]",
                    idle=[],
                )
            finally:
                muted_topic.delete()
        finally:
            subscription.update(email_notifications=None)
            set_presence(True)
        public.can_send_message_group_id = nobody.id
        public.save(update_fields=["can_send_message_group"])
        try:
            request(WEB, fallback, "A disallowed channel message.", channel=public, status=400)
        finally:
            public.can_send_message_group_id = everyone.id
            public.save(update_fields=["can_send_message_group"])
        never = UserProfile.AUTOMATICALLY_CHANGE_VISIBILITY_POLICY_NEVER
        on_send = UserProfile.AUTOMATICALLY_CHANGE_VISIBILITY_POLICY_ON_SEND
        on_initiation = UserProfile.AUTOMATICALLY_CHANGE_VISIBILITY_POLICY_ON_INITIATION
        followed = UserTopic.VisibilityPolicy.FOLLOWED
        unmuted = UserTopic.VisibilityPolicy.UNMUTED
        set_topic_policies(on_initiation, never)
        request(
            WEB,
            upstream,
            "An initiated topic.",
            channel=public,
            topic="First follow",
            visibility=followed,
        )
        request(API, upstream, "Joining an existing topic.", channel=public, topic="Planning [one]")
        set_topic_policies(on_send, never)
        request(
            API,
            upstream,
            "Following on send.",
            channel=public,
            topic="Planning [one]",
            visibility=followed,
        )
        request(WEB, upstream, "An already-followed topic.", channel=public, topic="Planning [one]")
        sender_subscription = Subscription.objects.filter(
            recipient_id=private.recipient_id, user_profile=sender.user
        )
        sender_subscription.update(is_muted=True)
        try:
            set_topic_policies(never, on_send)
            request(
                WEB,
                upstream,
                "An automatic unmute.",
                channel=private,
                topic="Unmute topic",
                visibility=unmuted,
            )
        finally:
            sender_subscription.update(is_muted=False)
            set_topic_policies(never, never)
        words = [
            AlertWord.objects.create(realm=realm, user_profile=sender.user, word="stack trace"),
            AlertWord.objects.create(realm=realm, user_profile=peer.user, word="release"),
            AlertWord.objects.create(realm=realm, user_profile=third, word="break glass"),
        ]
        try:
            request(API, upstream, "**Stack Trace!**", requested=[sender.id], alerted=[sender.id])
            request(WEB, upstream, "ready\trelease", requested=[peer.id], alerted=[peer.id])
            request(API, upstream, "prerelease", requested=[peer.id])
            request(
                WEB,
                upstream,
                "Release notes\n- break glass",
                channel=public,
                topic="Alerts",
                alerted=[peer.id, third.id],
            )
            request(API, fallback, "```\nrelease\n```", requested=[peer.id])
            special = AlertWord.objects.create(realm=realm, user_profile=third, word="résumé")
            try:
                request(WEB, fallback, "Un RÉSUMÉ", requested=[third.id], alerted=[third.id])
            finally:
                special.delete()
        finally:
            AlertWord.objects.filter(id__in=[word.id for word in words]).delete()
        return median(
            request(API, upstream, "Warm self message.", requested=[sender.id]) for _ in range(4)
        )

    everyone = NamedUserGroup.objects.get(
        realm=realm, name=SystemGroups.EVERYONE, is_system_group=True
    )
    try:
        alerts.delete()
        MutedUser.objects.get_or_create(user_profile=peer.user, muted_user=sender.user)
        UserProfile.objects.filter(id=third.id).update(enable_offline_email_notifications=True)
        set_topic_policies(
            UserProfile.AUTOMATICALLY_CHANGE_VISIBILITY_POLICY_NEVER,
            UserProfile.AUTOMATICALLY_CHANGE_VISIBILITY_POLICY_NEVER,
        )
        for invite_only, name in [
            (False, "Stage three public sends"),
            (True, "Stage three private sends"),
        ]:
            channel, created = create_stream_if_needed(
                realm, name, invite_only=invite_only, can_send_message_group=everyone
            )
            assert created
            channels.append(channel)
            Subscription.objects.bulk_create(
                [
                    Subscription(
                        user_profile_id=member,
                        recipient_id=channel.recipient_id,
                        active=True,
                        is_user_active=True,
                    )
                    for member in [sender.id, peer.id, third.id]
                ]
            )
        set_presence(True)
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, bodies = bodies, []
        Message.objects.filter(id__in=recorded).delete()
        UserTopic.objects.filter(stream__in=channels).delete()
        for channel in channels:
            channel.first_message_id = None
            channel.save(update_fields=["first_message_id"])
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert len(bodies) == len(reference)
            for i, (actual, expected) in enumerate(zip(bodies, reference, strict=True)):
                assert actual == expected, (i, actual, expected)
        before = counter.sample()
        assert proxy.request("POST", sender.host, sender.basic, f"{API}/messages")[0] == 502
        assert counter.sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        request(WEB, proxy.django_address, "After nginx rollback.", requested=[sender.id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{requests} send TLS requests, {requests} quota charges and activities, "
            f"{len(recorded)} message events and cache entries, {topic_events} ordered topic events"
        )
        print(f"Median warmed message POST: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        for key in recorded.values():
            cache_delete(key)
        Message.objects.filter(id__in=recorded).delete()
        AlertWord.objects.bulk_create(original_alerts)
        flush_realm_alert_words(sender.user.realm_id)
        muted.exclude(user_profile_id__in=initial_muted).delete()
        UserProfile.objects.filter(id=third.id).update(
            enable_offline_email_notifications=email_notify
        )
        if original_presence is None:
            third_presence.delete()
        else:
            third_presence.update(last_active_time=original_presence.last_active_time)
        set_topic_policies(auto_follow, auto_unmute)
        for channel in channels:
            recipient = channel.recipient_id
            channel.delete()
            Recipient.objects.filter(id=recipient).delete()
        realm.direct_message_initiator_group_id = initiator_group
        realm.direct_message_permission_group_id = permission_group
        realm.save(
            update_fields=[
                "direct_message_initiator_group",
                "direct_message_permission_group",
            ]
        )

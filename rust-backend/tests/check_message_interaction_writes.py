# ruff: noqa: INP001
"""Compare reaction and submessage mutations, recipient events and caching over TLS."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from django.conf import settings
from django.core.cache import cache
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, reserve_port, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1"
WEB = "/json"
MAP = "message-interactions-write-map.conf"
ROUTES = "message-interactions-write-routes.conf"
CACHE_FLAG = "ZULIP_RUST_MESSAGE_INTERACTION_CACHE_MANIFEST"


def cache_environment(stage: Path) -> dict[str, str]:
    from zerver.lib.cache import KEY_PREFIX, to_dict_cache_key_id
    from zerver.lib.emoji import emoji_codes_path

    sample = cache.make_key(KEY_PREFIX + to_dict_cache_key_id(0))
    manifest = stage / "interactions-cache.json"
    manifest.touch(mode=0o600)
    manifest.write_text(
        json.dumps(
            {
                "address": settings.CACHES["default"]["LOCATION"],
                "key_prefixes": [sample.removesuffix("message_dict:0")],
            }
        )
    )
    return {
        CACHE_FLAG: str(manifest),
        "ZULIP_RUST_USER_STATUS_EMOJI_CODES_FILE": str(emoji_codes_path),
        "ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS": str(settings.MOBILE_NOTIFICATIONS_SHARDS),
    }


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

    from zerver.lib.cache import cache_delete, cache_get, cache_set, to_dict_cache_key_id
    from zerver.lib.queue import mobile_notifications_queue_name
    from zerver.lib.streams import create_stream_if_needed
    from zerver.lib.user_message import DEFAULT_HISTORICAL_FLAGS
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

    realm = admin.user.realm
    client = get_client("website")
    nobody = NamedUserGroup.objects.get(realm=realm, name="role:nobody", is_system_group=True)
    public, _ = create_stream_if_needed(realm, "Stage three interaction proof")
    private, _ = create_stream_if_needed(
        realm,
        "Stage three hidden interaction proof",
        invite_only=True,
        history_public_to_subscribers=False,
        can_subscribe_group=nobody,
        can_add_subscribers_group=nobody,
    )
    public_recipient = public.recipient_id
    assert public_recipient is not None
    Subscription.objects.create(
        user_profile=admin.user, recipient_id=public_recipient, active=True, is_user_active=True
    )
    mobile = mobile_notifications_queue_name(admin.id)
    assert events.channel.queue_declare(mobile, durable=True).method.message_count == 0
    before_notifications = realm.enable_reaction_notifications
    before_push = admin.user.enable_offline_push_notifications
    realm.enable_reaction_notifications = True
    realm.save(update_fields=["enable_reaction_notifications"])
    admin.user.enable_offline_push_notifications = True
    admin.user.save(update_fields=["enable_offline_push_notifications"])

    def message(recipient: int | None) -> Message:
        assert recipient is not None
        return Message.objects.create(
            sender=admin.user,
            realm=realm,
            recipient_id=recipient,
            is_channel_message=True,
            subject="Interaction proof",
            content="Original interaction proof",
            rendered_content="<p>Original interaction proof</p>",
            rendered_content_version=1,
            date_sent=timezone_now(),
            sending_client=client,
        )

    public_message = message(public_recipient)
    hidden_message = message(private.recipient_id)
    receipts = UserMessage.objects.filter(user_profile=member.user, message=public_message)
    reactions = Reaction.objects.filter(message=public_message)
    submessages = SubMessage.objects.filter(message=public_message)
    response_bodies: list[dict[str, object]] = []
    ordinary_audience = sorted([admin.id, member.id])
    cache_key = to_dict_cache_key_id(public_message.id)

    def request(
        method: str,
        base: str,
        route: str,
        upstream: str,
        activity_name: str,
        data: dict[str, int | str],
        *,
        viewer: Actor = member,
        status: int = 200,
    ) -> float:
        route = f"{base}{route}?client=website&extra=1"
        auth = viewer.basic if base == API else viewer.web
        counter = counters[viewer.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            method,
            viewer.host,
            {**auth, "Content-Type": "application/x-www-form-urlencoded"},
            route,
            body=urlencode(data),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1], route)
        counter.record_allowed(before, response, route, status=status)
        activity.expect(
            user_id=viewer.id, client_id=client.id, query=activity_name, since=since, label=route
        )
        body = json.loads(response[1])
        if status != 503:
            response_bodies.append(body)
        if status == 200:
            assert body == {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
        return elapsed

    def react(
        add: bool,
        base: str,
        upstream: str,
        data: dict[str, int | str],
        *,
        viewer: Actor = member,
        message_id: int = public_message.id,
        status: int = 200,
    ) -> float:
        return request(
            "POST" if add else "DELETE",
            base,
            f"/messages/{message_id}/reactions",
            upstream,
            "add_reaction" if add else "remove_reaction",
            data,
            viewer=viewer,
            status=status,
        )

    def submessage(
        base: str,
        upstream: str,
        kind: str,
        content: str,
        *,
        viewer: Actor = member,
        status: int = 200,
    ) -> None:
        request(
            "POST",
            base,
            "/submessage",
            upstream,
            "process_submessage",
            {"message_id": public_message.id, "msg_type": kind, "content": content},
            viewer=viewer,
            status=status,
        )

    def event(data: dict[str, object], audience: list[int]) -> None:
        packet = events.next()
        users = packet["users"]
        assert isinstance(users, list)
        assert sorted(users) == audience
        assert packet["event"] == data, (packet["event"], data)
        events.count += 1

    def reaction_event(add: bool, viewer: Actor, *, notify: bool = False) -> None:
        data: dict[str, object] = {
            "type": "reaction",
            "op": "add" if add else "remove",
            "message_id": public_message.id,
            "user_id": viewer.id,
            "emoji_name": "car",
            "emoji_code": "1f697",
            "reaction_type": "unicode_emoji",
        }
        if notify:
            event({**data, "notify": True}, [admin.id])
        event(data, [member.id] if notify else ordinary_audience)

    def submessage_event(kind: str, content: str, viewer: Actor) -> None:
        stored = submessages.filter(sender=viewer.user, msg_type=kind, content=content).get()
        event(
            {
                "type": "submessage",
                "message_id": public_message.id,
                "sender_id": viewer.id,
                "submessage_id": stored.id,
                "msg_type": kind,
                "content": content,
            },
            ordinary_audience,
        )

    def ready() -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            response = proxy.request(
                "POST",
                member.host,
                {"Content-Type": "application/x-www-form-urlencoded"},
                f"{API}/messages/{public_message.id}/reactions",
                body="emoji_name=car",
            )
            consecutive = consecutive + 1 if response[0] == 401 else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        receipts.delete()
        reactions.delete()
        submessages.delete()
        cache_set(cache_key, b"stale fixture value")
        react(True, API, upstream, {"emoji_name": "car"})
        reaction_event(True, member, notify=True)
        assert cache_get(cache_key) != b"stale fixture value"
        assert int(receipts.get().flags) == DEFAULT_HISTORICAL_FLAGS
        method, properties, payload = events.channel.basic_get(mobile, auto_ack=True)
        assert properties is not None and payload is not None
        assert method is not None and not method.redelivered and properties.delivery_mode == 2
        assert json.loads(payload) == {
            "type": "reaction",
            "user_profile_id": admin.id,
            "reaction_id": reactions.get(user_profile=member.user).id,
        }
        react(True, WEB, fallback, {"emoji_name": "car"}, status=400)
        react(
            True,
            WEB,
            upstream,
            {"emoji_name": "unused_alias", "emoji_code": "1f697", "reaction_type": "unicode_emoji"},
            viewer=admin,
        )
        reaction_event(True, admin)
        assert reactions.get(user_profile=admin.user).emoji_name == "car"
        react(False, API, upstream, {"emoji_code": "1f697"})
        reaction_event(False, member)
        react(False, WEB, fallback, {"emoji_name": "car"}, status=400)
        react(False, WEB, upstream, {"emoji_name": "car"}, viewer=admin)
        reaction_event(False, admin)
        react(True, API, fallback, {"emoji_name": "car"}, message_id=hidden_message.id, status=400)
        assert not reactions.exists()
        assert events.channel.basic_get(mobile, auto_ack=True)[0] is None
        submessage(WEB, fallback, "sample", '{"proof":0}', status=400)
        submessage(API, upstream, "sample", '{"proof":1}', viewer=admin)
        submessage_event("sample", '{"proof":1}', admin)
        submessage(WEB, upstream, "sample", '{"proof":2}')
        submessage_event("sample", '{"proof":2}', member)
        submessage(API, upstream, "widget", '{"widget_type":"poll"}', viewer=admin)
        submessage_event("widget", '{"widget_type":"poll"}', admin)
        submessage(WEB, fallback, "sample", '{"bad":1}', status=400)
        assert submessages.count() == 3
        times = []
        for iteration in range(6):
            add = iteration % 2 == 0
            times.append(
                react(add, API if add else WEB, upstream, {"emoji_name": "car"}, viewer=admin)
            )
            reaction_event(add, admin)
        events.assert_empty()
        return median(times[2:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, response_bodies = response_bodies, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert response_bodies == reference
            manifest = Path(environment[CACHE_FLAG])
            previous = manifest.read_text()
            broken = json.loads(previous)
            broken["address"] = f"127.0.0.1:{reserve_port()}"
            manifest.write_text(json.dumps(broken))
            try:
                react(True, WEB, upstream, {"emoji_name": "car"}, status=503)
                assert not reactions.exists()
                events.assert_empty()
                assert events.channel.basic_get(mobile, auto_ack=True)[0] is None
            finally:
                manifest.write_text(previous)
        before = counters[admin.id].sample()
        path = f"{API}/messages/{public_message.id}/reactions"
        assert proxy.request("POST", admin.host, admin.basic, path)[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        react(True, WEB, proxy.django_address, {"emoji_name": "car"}, viewer=admin)
        reaction_event(True, admin)
        activity.assert_empty()
        events.assert_empty()
        assert events.count == 29
        counters[admin.id].verify_total(21)
        counters[member.id].verify_total(17)
        print(
            f"{proxy.requests} interaction TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered Tornado events and two mobile reaction notices"
        )
        print(f"Median warmed reaction mutation: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        realm.enable_reaction_notifications = before_notifications
        realm.save(update_fields=["enable_reaction_notifications"])
        admin.user.enable_offline_push_notifications = before_push
        admin.user.save(update_fields=["enable_offline_push_notifications"])
        Message.objects.filter(id__in=[public_message.id, hidden_message.id]).delete()
        cache_delete(cache_key)
        for channel in (public, private):
            recipient = channel.recipient_id
            assert recipient is not None
            channel.delete()
            Recipient.objects.filter(id=recipient).delete()

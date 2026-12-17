# ruff: noqa: INP001
"""Replay the welcome bot test message through both authenticated aliases."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from check_message_send import cache_environment as send_environment
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_WELCOME_BOT_EMAIL"
MAP = "welcome-message-map.conf"
ROUTES = "welcome-message-routes.conf"
PATH = "/realm/test_welcome_bot_custom_message"


def cache_environment(stage: Path) -> dict[str, str]:
    return {**send_environment(stage), CONFIG: settings.WELCOME_BOT}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.cache import cache_delete, cache_get, to_dict_cache_key_id
    from zerver.models import Message, MutedUser, UserMessage
    from zerver.models.clients import get_client
    from zerver.models.users import get_system_bot

    realm = admin.user.realm
    bot = get_system_bot(settings.WELCOME_BOT, realm.id)
    client = get_client("website")
    charges = dict.fromkeys(counters, 0)
    messages: dict[int, str] = {}
    snapshots: list[object] = []
    muted: MutedUser | None = None

    def ready() -> None:
        counter = 0

        def serving() -> bool:
            nonlocal counter
            status = proxy.request("POST", admin.host, {}, f"/api/v1{PATH}")[0]
            counter = counter + 1 if status == 401 else 0
            return counter == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        content: str,
        *,
        actor: Actor = admin,
        web: bool = False,
        status: int = 200,
        language: str = "en",
    ) -> float:
        path = f"{'/json' if web else '/api/v1'}{PATH}?extra=1"
        before = counters[actor.id].sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "POST",
            actor.host,
            {
                **(actor.web if web else actor.basic),
                "Accept-Language": language,
                "Content-Type": "application/x-www-form-urlencoded",
            },
            path,
            body=urlencode({"client": "website", "welcome_message_custom_text": content}),
        )
        elapsed = (perf_counter() - start) * 1000
        body = json.loads(response[1])
        if response[0] == 200:
            message_id = body["message_id"]
            messages[message_id] = to_dict_cache_key_id(message_id)
        assert (response[0], peer) == (status, upstream), (response, peer)
        counters[actor.id].record_allowed(before, response, path, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="send_test_welcome_bot_custom_message",
            since=since,
            label=path,
        )
        if status != 200:
            snapshots.append(body)
            events.assert_empty()
            return elapsed

        message_id = body.pop("message_id")
        key = messages[message_id]
        assert body == {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}
        message = Message.objects.select_related("sending_client", "recipient").get(id=message_id)
        assert message.sender_id == bot.id and message.realm_id == realm.id
        assert message.sending_client.name == "Internal" and message.subject == Message.DM_TOPIC
        assert not message.is_channel_message and message.rendered_content_version == 1
        assert message.rendered_content is not None and "<blockquote>" in message.rendered_content
        assert "user-group-mention silent" in message.rendered_content
        assert content in message.content
        packet = events.next()
        event = packet["event"]
        assert event["message"] == message_id and event["disable_external_notifications"] is True
        assert event["all_bot_user_ids"] == [bot.id] and event["presence_idle_user_ids"] == []
        assert event["message_dict"]["rendered_content"] == message.rendered_content
        assert {user["id"] for user in packet["users"]} == {bot.id, actor.id}
        receipts = dict(
            UserMessage.objects.filter(message_id=message_id).values_list(
                "user_profile_id", "flags"
            )
        )
        assert set(receipts) == {bot.id, actor.id}
        cache_bytes = cache_get(key)
        assert isinstance(cache_bytes, bytes)
        cache_data = json.loads(cache_bytes)
        assert cache_data["id"] == message_id and cache_data["content"] == message.content
        event["message"] = event["message_dict"]["id"] = cache_data["id"] = 0
        event["message_dict"]["timestamp"] = cache_data["timestamp"] = 0
        snapshots.append((packet, receipts, cache_data))
        events.count += 1
        events.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        nonlocal muted
        request(fallback, "", status=400)
        request(fallback, "Member cannot send", actor=member, web=True, status=400)
        request(fallback, "The algorithms are documented here.")
        request(fallback, "Example below:\n\n```\nExample\n```", web=True)
        samples = [
            request(upstream, "Welcome to the team!"),
            request(upstream, "**Bienvenue** à l’équipe.\n\n- Un\n- Deux", web=True),
            request(upstream, "نمونه با ایموجی 🙂 و `کد`", language="fa"),
        ]
        muted = MutedUser.objects.create(user_profile=admin.user, muted_user=bot)
        try:
            samples.append(request(upstream, "Quiet **test**", web=True))
        finally:
            muted.delete()
            muted = None
        return median(samples[1:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, snapshots = snapshots, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert snapshots == reference, [
                (expected, actual)
                for expected, actual in zip(reference, snapshots, strict=True)
                if expected != actual
            ]
        proxy.disable_route(ROUTES)
        ready()
        request(proxy.django_address, "Rollback still delivers", web=True)
        for uid, counter in counters.items():
            counter.verify_total(charges[uid])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} welcome bot TLS requests, {activity.count} charges and activities, "
            f"{events.count} matching DMs, receipts and Tornado events"
        )
        print(f"Median welcome bot test message: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        if muted is not None:
            muted.delete()
        UserMessage.objects.filter(message_id__in=messages).delete()
        Message.objects.filter(id__in=messages).delete()
        for key in messages.values():
            cache_delete(key)

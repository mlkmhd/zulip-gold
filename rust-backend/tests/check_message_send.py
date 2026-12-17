# ruff: noqa: INP001
"""Compare immediate self-DMs, stored messages, cache entries and Tornado deliveries."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from typing import Any
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from django.conf import settings
from django.core.cache import cache
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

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
            }
        ),
        "ZULIP_RUST_MAX_MESSAGE_LENGTH": str(settings.MAX_MESSAGE_LENGTH),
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
    from zerver.lib.cache import cache_delete, cache_get, to_dict_cache_key_id
    from zerver.models import AlertWord, Message, Recipient, UserMessage
    from zerver.models.alert_words import flush_realm_alert_words
    from zerver.models.clients import get_client

    recorded: dict[int, str] = {}
    bodies: list[dict[str, Any]] = []
    counter = counters[sender.id]
    requests = 0
    alerts = AlertWord.objects.filter(user_profile_id=sender.id)
    original_alerts = list(alerts)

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
        client: str = "StageThree",
        status: int = 200,
        local: bool = False,
    ) -> float:
        nonlocal requests
        path = f"{base}/messages?extra=1"
        headers = sender.basic if base == API else sender.web
        payload = {
            "type": "direct" if base == API else "private",
            "content": content,
            "client": client,
        }
        if requested is not None:
            payload["to"] = json.dumps(requested)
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
            {**headers, "Content-Type": "application/x-www-form-urlencoded"},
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
        assert row.recipient.type == Recipient.DIRECT_MESSAGE_GROUP
        assert row.sending_client.name == stored_client
        assert row.subject == Message.DM_TOPIC and row.rendered_content_version == 1
        assert not row.is_channel_message and not row.has_attachment and not row.has_image
        assert since <= row.date_sent.timestamp() <= time()
        url = body.pop("message_url")
        assert body.pop("message_link") == url
        users = [sender.id] if requested != [peer.id] else sorted([sender.id, peer.id])
        slug = ",".join(map(str, users))
        assert url == f"{sender.user.realm.url}/#narrow/dm/{slug}/near/{id}"
        assert body == {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}

        packet = events.next()
        event = packet["event"]
        assert event["message"] == id
        message = event["message_dict"]
        assert message["id"] == id and message["timestamp"] == int(row.date_sent.timestamp())
        assert message["rendered_content"] == row.rendered_content
        assert message["client"] == stored_client
        assert sorted(user["id"] for user in packet["users"]) == users
        if local:
            assert (event["local_id"], event["sender_queue_id"]) == ("41.1", "private-queue")
        flags = UserMessage.objects.filter(message_id=id).values_list("user_profile_id", "flags")
        assert sorted(uid for uid, _ in flags) == users
        expected_read = json.loads(sender_read) if sender_read is not None else None
        if expected_read is None:
            expected_read = stored_client in {"website", "ZulipDesktop"}
        actual = flags.get(user_profile_id=sender.id)[1]
        assert bool(actual & int(UserMessage.flags.read)) == expected_read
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
        request(WEB, fallback, "Other recipient.", requested=[peer.id])
        return median(
            request(API, upstream, "Warm self message.", requested=[sender.id]) for _ in range(4)
        )

    try:
        alerts.delete()
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, bodies = bodies, []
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
            f"{requests} send TLS requests, {requests} quota charges and activities, {len(recorded)} message events and cache entries"
        )
        print(f"Median warmed self-message POST: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        for key in recorded.values():
            cache_delete(key)
        Message.objects.filter(id__in=recorded).delete()
        AlertWord.objects.bulk_create(original_alerts)
        flush_realm_alert_words(sender.user.realm_id)

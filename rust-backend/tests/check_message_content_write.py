# ruff: noqa: INP001
"""Compare ordinary DM edits, cache invalidation and Tornado updates over TLS."""

from __future__ import annotations

import hashlib
import json
from datetime import timedelta
from pathlib import Path
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING, cast
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from check_message_send import cache_environment as send_cache_environment
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import Message

API = "/api/v1"
WEB = "/json"
MAP = "message-content-write-map.conf"
ROUTES = "message-read-one-routes.conf"
CONFIG = "ZULIP_RUST_MESSAGE_CONTENT_WRITES"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
OK = {
    "result": "success",
    "msg": "",
    "ignored_parameters_unsupported": ["extra"],
    "detached_uploads": [],
}
INITIAL = "Original content"
INITIAL_HTML = "<p>Original content</p>"


def cache_environment(stage: Path) -> dict[str, str]:
    return {CONFIG: "1", **send_cache_environment(stage)}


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

    from zerver.lib.cache import cache_delete, cache_get, cache_set, to_dict_cache_key_id
    from zerver.models import AlertWord, Message, Recipient, UserMessage
    from zerver.models.alert_words import flush_realm_alert_words
    from zerver.models.clients import get_client
    from zerver.models.recipients import (
        get_direct_message_group,
        get_or_create_direct_message_group,
    )

    realm = sender.user.realm
    client = get_client("website")
    permission = realm.allow_message_editing
    deadline = realm.message_content_edit_limit_seconds
    counters_by_id = dict.fromkeys(counters, 0)
    results: list[dict[str, object]] = []
    reference_events: list[dict[str, object]] = []
    messages: list[Message] = []
    new_groups: list[Recipient] = []
    # Add a new word without replacing existing user preferences in the fixture.
    alert, created = AlertWord.objects.get_or_create(
        realm=realm, user_profile=peer.user, word="migrationproof"
    )
    flush_realm_alert_words(realm.id)
    read_flags = int(UserMessage.flags.read | UserMessage.flags.is_private)
    peer_flags = int(UserMessage.flags.starred | UserMessage.flags.is_private)

    def message(with_peer: bool = True) -> Message:
        members = [sender.id, peer.id] if with_peer else [sender.id]
        original = get_direct_message_group(members)
        group = get_or_create_direct_message_group(members)
        if original is None:
            new_groups.append(Recipient.objects.get(id=group.recipient_id))
        item = Message.objects.create(
            sender=sender.user,
            realm=realm,
            recipient_id=group.recipient_id,
            is_channel_message=False,
            subject="\x07",
            content=INITIAL,
            rendered_content=INITIAL_HTML,
            rendered_content_version=1,
            date_sent=now(),
            sending_client=client,
        )
        messages.append(item)
        UserMessage.objects.create(user_profile=sender.user, message=item, flags=read_flags)
        if with_peer:
            UserMessage.objects.create(user_profile=peer.user, message=item, flags=peer_flags)
        return item

    main = message()
    note = message(with_peer=False)

    def url(base: str, item: Message) -> str:
        return f"{base}/messages/{item.id}"

    def request(
        base: str,
        upstream: str,
        fields: dict[str, str],
        *,
        item: Message = main,
        actor: Actor = sender,
        status: int = 200,
    ) -> float:
        counter = counters[actor.id]
        headers = actor.basic if base == API else actor.web
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        response, peer_address = proxy.observe(
            "PATCH",
            actor.host,
            {**headers, **FORM},
            f"{url(base, item)}?client=website&extra=1",
            body=urlencode(fields),
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer_address) == (status, upstream), (
            response[0],
            peer_address,
            response[1],
        )
        counter.record_allowed(before, response, base, status=status)
        counters_by_id[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="update_message_backend",
            since=since,
            label=base,
        )
        body = json.loads(response[1])
        if status == 200:
            assert body == OK
        results.append(body)
        return elapsed

    def edit(
        base: str,
        upstream: str,
        content: str,
        expected: str,
        *,
        item: Message = main,
        alert_flag: bool = False,
    ) -> float:
        item.refresh_from_db()
        previous, previous_html = item.content, item.rendered_content
        prior_history = json.loads(item.edit_history or "[]")
        cache_key = to_dict_cache_key_id(item.id)
        cache_set(cache_key, "stale cache entry")
        assert cache_get(cache_key) is not None
        elapsed = request(
            base,
            upstream,
            {
                "content": content,
                "prev_content_sha256": hashlib.sha256(previous.encode()).hexdigest(),
            },
            item=item,
        )
        assert cache_get(cache_key) is None
        item.refresh_from_db()
        assert item.content == expected and item.last_edit_time is not None
        assert not item.has_link and not item.has_attachment and not item.has_image
        notice = events.next()
        event = cast(dict[str, object], notice["event"])
        event_ts = int(item.last_edit_time.timestamp())
        assert event.pop("edit_timestamp") == event_ts
        assert event["type"] == "update_message" and event["content"] == expected
        assert event["orig_content"] == previous and event["orig_rendered_content"] == previous_html
        assert event["rendered_content"] == item.rendered_content
        assert event["is_me_message"] is expected.startswith("/me ")
        assert json.loads(item.edit_history or "[]") == [
            {
                "user_id": sender.id,
                "timestamp": event_ts,
                "prev_content": previous,
                "prev_rendered_content": previous_html,
                "prev_rendered_content_version": 1,
            },
            *prior_history,
        ]
        users = cast(list[dict[str, object]], notice["users"])
        assert users[0] == {"id": sender.id, "flags": ["read"]}
        if item.id == main.id:
            flags = ["starred", "has_alert_word"] if alert_flag else ["starred"]
            assert users == [{"id": sender.id, "flags": ["read"]}, {"id": peer.id, "flags": flags}]
            assert (
                UserMessage.objects.get(message=item, user_profile=peer.user).flags_list() == flags
            )
        else:
            assert len(users) == 1
        reference_events.append(notice)
        events.count += 1
        events.assert_empty()
        return elapsed

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request(
                "PATCH", sender.host, FORM, url(API, main), body="content=ready"
            )[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        Message.objects.filter(id__in=[main.id, note.id]).update(
            content=INITIAL,
            rendered_content=INITIAL_HTML,
            edit_history=None,
            last_edit_time=None,
            date_sent=now(),
        )
        UserMessage.objects.filter(message=main, user_profile=peer.user).update(flags=peer_flags)
        edit(
            API,
            upstream,
            "First **strong** update migrationproof",
            "First **strong** update migrationproof",
            alert_flag=True,
        )
        assert main.rendered_content == "<p>First <strong>strong</strong> update migrationproof</p>"
        edit(WEB, upstream, "   ", "(deleted)")
        edit(WEB, upstream, "/me edits these notes", "/me edits these notes", item=note)
        request(
            API, fallback, {"content": "Stale edit", "prev_content_sha256": "0" * 64}, status=400
        )
        request(WEB, fallback, {"content": "Unauthorized edit"}, actor=peer, status=400)
        Message.objects.filter(id=main.id).update(date_sent=now() - timedelta(days=1))
        request(API, fallback, {"content": "Expired edit"}, status=400)
        Message.objects.filter(id=main.id).update(date_sent=now())
        events.assert_empty()
        timings = [
            edit(API, upstream, f"Warm edit {number}", f"Warm edit {number}") for number in range(6)
        ]
        return median(timings[2:])

    try:
        realm.allow_message_editing = True
        realm.message_content_edit_limit_seconds = 60
        realm.save(update_fields=["allow_message_editing", "message_content_edit_limit_seconds"])
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, results = results, []
        django_events, reference_events = reference_events, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert results == reference
            assert reference_events == django_events
        before = counters[sender.id].sample()
        headers = {**sender.basic, **FORM}
        assert (
            proxy.request("PATCH", sender.host, headers, url(API, main), body="content=down")[0]
            == 502
        )
        assert counters[sender.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        edit(WEB, proxy.django_address, "Rollback edit", "Rollback edit")
        for user_id, counter in counters.items():
            counter.verify_total(counters_by_id[user_id])
        activity.assert_empty()
        print(
            f"{proxy.requests} direct message edit TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered message events and cache invalidations"
        )
        print(f"Median direct message edit: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        realm.allow_message_editing = permission
        realm.message_content_edit_limit_seconds = deadline
        realm.save(update_fields=["allow_message_editing", "message_content_edit_limit_seconds"])
        for item in messages:
            cache_delete(to_dict_cache_key_id(item.id))
            item.delete()
        for recipient in new_groups:
            recipient.delete()
        if created:
            alert.delete()
        flush_realm_alert_words(realm.id)

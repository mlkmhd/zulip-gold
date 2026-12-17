# ruff: noqa: INP001
"""Replay an ordinary channel message report and its private confirmation."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from check_welcome_message import cache_environment as welcome_environment
from django.conf import settings
from django.utils import timezone
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_MESSAGE_REPORT_BOT_EMAIL"
MAP = "message-report-map.conf"
ROUTES = "message-report-routes.conf"
FORM = {"Content-Type": "application/x-www-form-urlencoded", "Accept-Language": "en"}


def report_environment(stage: Path) -> dict[str, str]:
    return {**welcome_environment(stage), CONFIG: settings.NOTIFICATION_BOT}


def exercise(
    proxy: PrivateReadProxy,
    reporter: Actor,
    moderator: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.cache import cache_delete, cache_get, to_dict_cache_key_id
    from zerver.lib.streams import create_stream_if_needed
    from zerver.models import (
        Message,
        Realm,
        RealmFilter,
        Recipient,
        Stream,
        Subscription,
        UserMessage,
    )
    from zerver.models.clients import get_client
    from zerver.models.users import get_system_bot

    realm = reporter.user.realm
    client = get_client("website")
    bot = get_system_bot(settings.NOTIFICATION_BOT, realm.id)
    source, source_created = create_stream_if_needed(realm, "Stage three report source")
    moderation, target_created = create_stream_if_needed(
        realm, "Stage three moderation requests", invite_only=True
    )
    assert source_created and target_created
    original_channel_id = realm.moderation_request_channel_id
    filters = RealmFilter.objects.filter(realm=realm)
    original_filters = list(filters)
    filters.delete()
    Realm.objects.filter(id=realm.id).update(moderation_request_channel=moderation)
    Subscription.objects.create(
        recipient_id=moderation.recipient_id,
        user_profile=moderator.user,
        is_user_active=True,
        active=True,
    )
    original = Message.objects.create(
        realm=realm,
        sender=moderator.user,
        recipient_id=source.recipient_id,
        date_sent=timezone.now().replace(microsecond=0),
        content="This is a synthetic message.",
        rendered_content="<p>This is a synthetic message.</p>",
        rendered_content_version=1,
        subject="Fixture topic",
        sending_client=client,
        is_channel_message=True,
    )
    initial_latest = Message.objects.order_by("-id").values_list("id", flat=True).first()
    sent = Message.objects.filter(realm=realm, sender=bot, id__gt=initial_latest)
    pending: list[object] = []
    counter = counters[reporter.id]
    path = f"/messages/{original.id}/report"
    charge_count = 0

    def ready(upstream: str) -> None:
        def serving() -> bool:
            response, observed = proxy.observe(
                "POST", reporter.host, FORM, f"/api/v1{path}", body="report_type=spam"
            )
            return response[0] == 401 and observed == upstream

        wait_until(serving, timeout=30)

    def reset() -> None:
        for message_id in sent.values_list("id", flat=True):
            cache_delete(to_dict_cache_key_id(message_id))
        sent.delete()
        Stream.objects.filter(id=moderation.id).update(first_message_id=None)

    def request(
        upstream: str,
        *,
        web: bool = False,
        reason: str = "spam",
        description: str = "Synthetic moderation note",
        status: int = 200,
    ) -> float:
        nonlocal charge_count
        route = ("/json" if web else "/api/v1") + path + "?client=website&extra=1"
        since = int(time())
        before = counter.sample()
        ids = list(sent.values_list("id", flat=True))
        start = perf_counter()
        response, observed = proxy.observe(
            "POST",
            reporter.host,
            {**(reporter.web if web else reporter.basic), **FORM},
            route,
            body=urlencode({"report_type": reason, "description": description}),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], observed) == (status, upstream), (response, observed)
        counter.record_allowed(before, response, route, status=status)
        charge_count += 1
        activity.expect(
            user_id=reporter.id,
            client_id=client.id,
            query="report_message_backend",
            since=since,
            label=route,
        )
        body = json.loads(response[1])
        pending.append(body)
        created = list(
            sent.exclude(id__in=ids).select_related("recipient", "sending_client").order_by("id")
        )
        if status == 200:
            assert body == {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
            inboxes = [{moderator.id}, {bot.id, reporter.id}]
            assert len(created) == 2
            assert created[0].recipient_id == moderation.recipient_id
            assert created[1].recipient.type == Recipient.DIRECT_MESSAGE_GROUP
            for message, inbox in zip(created, inboxes, strict=True):
                assert message.sending_client.name == "Internal"
                packet = events.next()
                event = packet["event"]
                assert event["message"] == message.id
                assert {user["id"] for user in packet["users"]} == inbox
                receipts = dict(
                    UserMessage.objects.filter(message=message).values_list(
                        "user_profile_id", "flags"
                    )
                )
                assert set(receipts) == inbox
                cached = cache_get(to_dict_cache_key_id(message.id))
                assert isinstance(cached, bytes)
                cache_data = json.loads(cached)
                event["message"] = event["message_dict"]["id"] = cache_data["id"] = 0
                event["message_dict"]["timestamp"] = cache_data["timestamp"] = 0
                pending.append(
                    (message.content, message.rendered_content, packet, receipts, cache_data)
                )
                events.count += 1
        else:
            assert not created
        events.assert_empty()
        activity.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        timings = [request(upstream), request(upstream, web=True, reason="harassment")]
        request(fallback, reason="other", description="", status=400)
        return median(timings)

    try:
        ready(proxy.django_address)
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, pending = pending, []
        reset()
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert pending == reference, (pending, reference)
            proxy.disable_route(ROUTES)
            ready(proxy.django_address)
            request(proxy.django_address)
        counter.verify_total(charge_count)
        print(f"{charge_count} message reports, {events.count} channel and confirmation events")
        print(f"Median report: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        reset()
        Realm.objects.filter(id=realm.id).update(moderation_request_channel_id=original_channel_id)
        RealmFilter.objects.bulk_create(original_filters)
        original.delete()
        moderation.delete()
        source.delete()

# ruff: noqa: INP001
"""Rehearse export requests with no export worker running."""

from __future__ import annotations

import json
from datetime import timedelta
from pathlib import Path
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from django.utils.timezone import now
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import RealmExport

CONFIG = "ZULIP_RUST_REALM_EXPORT_QUEUE"
MAP = "realm-export-write-map.conf"
ROUTES = "realm-exports-routes.conf"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
OK = {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}
API = "/api/v1/export/realm"
WEB = "/json/export/realm"


def export_environment(stage: Path) -> dict[str, str]:
    from zerver.lib.queue import high_latency_queue_name
    from zerver.models import Realm

    realm = Realm.objects.get(string_id="zulip")
    return {
        CONFIG: high_latency_queue_name(),
        "ZULIP_RUST_LOCAL_EXPORT_ORIGINS": json.dumps({realm.id: realm.url}),
    }


def exercise(
    proxy: PrivateReadProxy,
    owner: Actor,
    admin: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from analytics.models import RealmCount
    from zerver.lib.export import get_realm_exports_serialized
    from zerver.lib.queue import high_latency_queue_name
    from zerver.models import RealmExport
    from zerver.models.clients import get_client

    realm = owner.user.realm
    client = get_client("website")
    recipients = set(realm.get_human_admin_users().values_list("id", flat=True))
    high_latency = high_latency_queue_name()
    assert events.channel.queue_declare(high_latency, durable=True).method.message_count == 0
    original_owner_setting = realm.owner_full_content_access
    replies: list[dict[str, object]] = []
    charges = dict.fromkeys(counters, 0)
    rows: list[RealmExport] = []
    stats: list[RealmCount] = []
    jobs = 0

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", owner.host, FORM, API)[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        actor: Actor,
        upstream: str,
        *,
        alias: str = API,
        kind: str | None = None,
        status: int = 200,
    ) -> float:
        counter = counters[actor.id]
        headers = actor.basic if alias == API else actor.web
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "POST",
            actor.host,
            {**headers, **FORM},
            f"{alias}?client=website&extra=1",
            body=urlencode({"export_type": kind}) if kind is not None else "",
        )
        elapsed = (perf_counter() - start) * 1000
        reply = json.loads(response[1])
        if response[0] == 200 and isinstance(reply.get("id"), int):
            rows.append(RealmExport.objects.get(realm=realm, id=reply["id"]))
        assert (response[0], peer) == (status, upstream), (response[0], peer, reply)
        counter.record_allowed(before, response, alias, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id, client_id=client.id, query="export_realm", since=since, label=alias
        )
        if status != 200:
            replies.append(reply)
            events.assert_empty()
            assert events.channel.basic_get(high_latency, auto_ack=True)[0] is None
            return elapsed
        id = reply.pop("id")
        assert reply == OK and rows[-1].id == id
        row = rows[-1]
        assert row.status == RealmExport.REQUESTED and row.acting_user_id == actor.id
        assert row.type == RealmExport.EXPORT_TYPES[kind or "public"]
        assert row.date_started is None and row.export_path is None
        notice = events.next()
        assert set(notice["users"]) == recipients
        assert notice["event"] == {
            "type": "realm_export",
            "exports": get_realm_exports_serialized(realm),
        }
        events.count += 1
        work: list[dict[str, object]] = []

        def queued() -> bool:
            method, _, body = events.channel.basic_get(high_latency, auto_ack=True)
            if method is None:
                return False
            work.append(json.loads(body))
            return True

        wait_until(queued, timeout=3)
        assert work == [
            {"type": "realm_export", "user_profile_id": actor.id, "realm_export_id": row.id}
        ]
        nonlocal jobs
        jobs += 1
        events.assert_empty()
        return elapsed

    def clear() -> None:
        RealmExport.objects.filter(id__in=[row.id for row in rows]).delete()
        RealmCount.objects.filter(id__in=[row.id for row in stats]).delete()
        rows.clear()
        stats.clear()

    def replay(upstream: str, fallback: str) -> float:
        realm.owner_full_content_access = False
        realm.save(update_fields=["owner_full_content_access"])
        request(owner, fallback, kind="full_without_consent", status=400)
        realm.owner_full_content_access = True
        realm.save(update_fields=["owner_full_content_access"])
        request(admin, fallback, alias=WEB, kind="full_without_consent", status=400)
        high_count = RealmCount.objects.create(
            realm=realm,
            property="messages_sent:message_type:day",
            subgroup="private_stream",
            end_time=now() - timedelta(days=31),
            value=300000,
        )
        stats.append(high_count)
        request(owner, fallback, alias=WEB, kind="full_with_consent", status=400)
        samples = [request(admin, upstream)]
        high_count.delete()
        samples.append(request(admin, upstream, alias=WEB, kind="full_with_consent"))
        samples.append(request(owner, upstream, kind="full_without_consent"))
        samples.append(request(owner, upstream, alias=WEB))
        samples.append(request(admin, upstream, kind="public"))
        request(owner, fallback, status=400)
        clear()
        return median(samples[1:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, replies = replies, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert replies == reference
        proxy.disable_route(ROUTES)
        ready()
        request(owner, proxy.django_address, alias=WEB)
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        events.assert_empty()
        activity.assert_empty()
        print(
            f"{proxy.requests} realm export TLS requests, {activity.count} quota charges and activities, {events.count} ordered admin events and {jobs} deferred jobs"
        )
        print(f"Median export request: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        clear()
        realm.owner_full_content_access = original_owner_setting
        realm.save(update_fields=["owner_full_content_access"])

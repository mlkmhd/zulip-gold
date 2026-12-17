# ruff: noqa: INP001
"""Compare self-subscription writes, audit records and peer events through TLS."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import Stream

MAP = "own-subscriptions-read-write-map.conf"
ROUTES = "own-subscriptions-routes.conf"
CONFIG = "ZULIP_RUST_OWN_SUBSCRIPTION_WRITE_LIMIT"
API = "/api/v1/users/me/subscriptions"
WEB = "/json/users/me/subscriptions"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
OK = {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.message import get_last_message_id
    from zerver.lib.streams import create_stream_if_needed
    from zerver.lib.user_groups import get_system_user_group_by_name
    from zerver.models import RealmAuditLog, Subscription, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups
    from zerver.models.realm_audit_logs import AuditLogEventType

    realm = member.user.realm
    client = get_client("website")
    initial_access = realm.can_access_all_users_group_id
    everyone = get_system_user_group_by_name(SystemGroups.EVERYONE, realm.id)
    channel, created = create_stream_if_needed(
        realm,
        "stage-three-subscription",
        acting_user=admin.user,
        default_push_notifications=True,
    )
    assert created and channel.recipient_id is not None
    foreign, created = create_stream_if_needed(
        realm,
        "stage-three-private-subscription",
        acting_user=admin.user,
        invite_only=True,
    )
    assert created and foreign.recipient_id is not None
    initial_color = "#008BDD"
    peers = set(
        UserProfile.objects.filter(realm=realm, is_active=True)
        .exclude(role=600)
        .values_list("id", flat=True)
    ) - {member.id}
    audit = RealmAuditLog.objects.filter(
        modified_user=member.user,
        modified_stream=channel,
        event_type__in=[
            AuditLogEventType.SUBSCRIPTION_CREATED,
            AuditLogEventType.SUBSCRIPTION_ACTIVATED,
            AuditLogEventType.SUBSCRIPTION_DEACTIVATED,
        ],
    )
    sub = Subscription.objects.filter(user_profile=member.user, recipient_id=channel.recipient_id)
    assert events.channel.queue_declare("deferred_work", durable=True).method.message_count == 0
    before_id = 0
    counts = dict.fromkeys(counters, 0)
    jobs = 0
    reference_payloads: list[dict[str, object]] = []
    reply_errors: list[dict[str, object]] = []

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", member.host, FORM, API, body="subscriptions=[]")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def wire(
        route: str,
        method: str,
        upstream: str,
        *,
        target: Stream = channel,
        color: str | None = None,
        status: int = 200,
    ) -> tuple[dict[str, object], float]:
        auth = member.basic if route == API else member.web
        detail = {"name": target.name}
        if color is not None:
            detail["color"] = color
        data = urlencode(
            {"subscriptions": json.dumps([detail] if method == "POST" else [target.name])}
        )
        counter = counters[member.id]
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        response, peer = proxy.observe(
            method,
            member.host,
            {**auth, **FORM},
            f"{route}?client=website&extra=1",
            body=data,
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, route, status=status)
        counts[member.id] += 1
        activity.expect(
            user_id=member.id,
            client_id=client.id,
            query="add_subscriptions_backend"
            if method == "POST"
            else "remove_subscriptions_backend",
            since=since,
            label=route,
        )
        return json.loads(response[1]), elapsed

    def check_peer(op: str) -> None:
        notice = events.next()
        assert set(notice["users"]) == peers
        assert notice["event"] == {
            "type": "subscription",
            "op": op,
            "stream_ids": [channel.id],
            "user_ids": [member.id],
        }
        events.count += 1

    def join(route: str, upstream: str, *, first: bool = False, already: bool = False) -> float:
        nonlocal before_id
        existing_color = initial_color if first else "#FDFDFD"
        result, elapsed = wire(route, "POST", upstream, color=existing_color)
        assert result == {
            **OK,
            "subscribed": {} if already else {str(member.id): [channel.name]},
            "already_subscribed": {str(member.id): [channel.name]} if already else {},
            "new_subscription_messages_sent": True,
        }
        row = sub.get()
        assert row.active and row.color == initial_color and row.push_notifications
        channel.refresh_from_db()
        assert channel.subscriber_count == 1
        if already:
            assert not audit.filter(id__gt=before_id).exists()
            events.assert_empty()
            return elapsed
        entry = audit.filter(id__gt=before_id).get()
        before_id = entry.id
        assert entry.event_last_message_id == get_last_message_id()
        assert entry.event_type == (
            AuditLogEventType.SUBSCRIPTION_CREATED
            if first
            else AuditLogEventType.SUBSCRIPTION_ACTIVATED
        )
        assert entry.acting_user_id == member.id
        notice = events.next()
        assert notice["users"] == [member.id]
        event = notice["event"]
        subscriptions = event.pop("subscriptions")
        assert event == {"type": "subscription", "op": "add"}
        assert len(subscriptions) == 1
        detail = subscriptions[0]
        assert detail["stream_id"] == channel.id
        assert detail["subscribers"] == [member.id]
        assert detail["color"] == row.color and detail["push_notifications"] is True
        reference_payloads.append(detail)
        events.count += 1
        check_peer("peer_add")
        events.assert_empty()
        return elapsed

    def leave(route: str, upstream: str, *, already: bool = False) -> float:
        nonlocal before_id, jobs
        result, elapsed = wire(route, "DELETE", upstream)
        assert result == {
            **OK,
            "removed": [] if already else [channel.name],
            "not_removed": [channel.name] if already else [],
            "messages_sent_to_removed_subscribers": False,
        }
        assert not sub.get().active
        channel.refresh_from_db()
        assert channel.subscriber_count == 0
        if already:
            assert not audit.filter(id__gt=before_id).exists()
            events.assert_empty()
            return elapsed
        entry = audit.filter(id__gt=before_id).get()
        before_id = entry.id
        assert entry.event_last_message_id == get_last_message_id()
        assert entry.event_type == AuditLogEventType.SUBSCRIPTION_DEACTIVATED
        assert entry.acting_user_id == member.id
        check_peer("peer_remove")
        assert events.next() == {
            "users": [member.id],
            "event": {
                "type": "subscription",
                "op": "remove",
                "subscriptions": [{"name": channel.name, "stream_id": channel.id}],
            },
        }
        events.count += 1
        _, props, body = events.channel.basic_get("deferred_work", auto_ack=True)
        assert props is not None and props.delivery_mode == 2 and body is not None
        assert json.loads(body) == {
            "type": "mark_stream_messages_as_read",
            "user_profile_id": member.id,
            "stream_recipient_ids": [channel.recipient_id],
        }
        jobs += 1
        events.assert_empty()
        return elapsed

    def check_reads(upstream: str) -> None:
        counter = counters[member.id]
        for path, headers in ((API, member.basic), (WEB, member.web)):
            before = counter.sample()
            since = int(time())
            response, peer = proxy.observe(
                "GET", member.host, headers, f"{path}?client=website&include_subscribers=true"
            )
            assert (response[0], peer) == (200, upstream), (response[0], peer)
            counter.record_allowed(before, response, path, status=200)
            counts[member.id] += 1
            activity.expect(
                user_id=member.id,
                client_id=client.id,
                query="list_subscriptions_backend",
                since=since,
                label=path,
            )
            payload = json.loads(response[1])
            detail = next(sub for sub in payload["subscriptions"] if sub["stream_id"] == channel.id)
            assert detail["color"] == initial_color
            assert detail["subscribers"] == [member.id]

    def replay(upstream: str, fallback: str) -> tuple[float, float]:
        sub.delete()
        channel.subscriber_count = 0
        channel.save(update_fields=["subscriber_count"])
        denied, _ = wire(WEB, "POST", fallback, target=foreign, status=400)
        reply_errors.append(denied)
        join(API, upstream, first=True)
        check_reads(upstream)
        join(WEB, upstream, already=True)
        leave(WEB, upstream)
        leave(API, upstream, already=True)
        measurements = [(join(WEB, upstream), leave(API, upstream)) for _ in range(5)]
        return median(row[0] for row in measurements[1:]), median(
            row[1] for row in measurements[1:]
        )

    try:
        realm.can_access_all_users_group = everyone
        realm.save(update_fields=["can_access_all_users_group"])
        ready()
        python_times = replay(proxy.django_address, proxy.django_address)
        django, reference_payloads = reference_payloads, []
        failures, reply_errors = reply_errors, []
        with rust_http_service(
            {
                **environment,
                CONFIG: str(settings.MAX_BULK_SUBSCRIPTION_MESSAGES),
                "ZULIP_RUST_OWN_SUBSCRIPTION_THRESHOLD": "50",
            }
        ) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_times = replay(upstream, f"{upstream} : {proxy.django_address}")
            for actual, expected in zip(reference_payloads, django, strict=True):
                assert actual == expected, {
                    key: (actual.get(key), expected.get(key))
                    for key in actual.keys() | expected.keys()
                    if key not in actual or key not in expected or actual[key] != expected[key]
                }
            assert reply_errors == failures
        before = counters[member.id].sample()
        assert (
            proxy.request(
                "POST", member.host, {**member.web, **FORM}, WEB, body="subscriptions=[]"
            )[0]
            == 502
        )
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        join(WEB, proxy.django_address)
        leave(API, proxy.django_address)
        counters[member.id].verify_total(counts[member.id])
        assert counters[admin.id].count == counts[admin.id] == 0
        assert counters[admin.id].sample().arrival is None
        activity.assert_empty()
        print(
            f"{proxy.requests} self-subscription TLS requests, {activity.count} quota charges and activities, {events.count} ordered subscription events and {jobs} mark-read jobs"
        )
        print(f"Median rejoin: Django {python_times[0]:.2f} ms, Rust {rust_times[0]:.2f} ms")
        print(f"Median leave: Django {python_times[1]:.2f} ms, Rust {rust_times[1]:.2f} ms")
    finally:
        realm.can_access_all_users_group_id = initial_access
        realm.save(update_fields=["can_access_all_users_group"])
        audit.delete()
        channel.delete()
        foreign.delete()

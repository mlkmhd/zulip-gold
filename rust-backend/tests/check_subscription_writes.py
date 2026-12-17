# ruff: noqa: INP001
"""Rehearse channel subscription settings, audit entries and owner events."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/users/me/subscriptions"
WEB = "/json/users/me/subscriptions"
MAP = "subscription-write-map.conf"
ROUTES = "subscription-write-routes.conf"


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.streams import create_stream_if_needed
    from zerver.models import NamedUserGroup, RealmAuditLog, Recipient, Subscription
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType

    realm = member.user.realm
    client = get_client("website")
    nobody = NamedUserGroup.objects.get(realm=realm, name="role:nobody", is_system_group=True)
    public, _ = create_stream_if_needed(realm, "Stage three subscription settings proof")
    unsubscribed, _ = create_stream_if_needed(realm, "Stage three unsubscribed settings proof")
    private, _ = create_stream_if_needed(
        realm,
        "Stage three private subscription settings proof",
        invite_only=True,
        can_subscribe_group=nobody,
        can_add_subscribers_group=nobody,
    )
    subscription = Subscription.objects.create(
        user_profile=member.user,
        recipient_id=public.recipient_id,
        active=True,
        is_user_active=True,
    )
    audit = RealmAuditLog.objects.filter(
        realm=realm,
        event_type=AuditLogEventType.SUBSCRIPTION_PROPERTY_CHANGED,
        modified_user=member.user,
    )
    written = audit.filter(id__gt=audit.order_by("-id").values_list("id", flat=True).first() or 0)
    audit_ids: list[int] = []
    checked: list[dict[str, object]] = []
    mutable_values = [
        "is_muted",
        "color",
        "pin_to_top",
        "wildcard_mentions_notify",
        "desktop_notifications",
        "audible_notifications",
        "push_notifications",
        "email_notifications",
    ]
    initial = {field: getattr(subscription, field) for field in mutable_values}

    def request(
        method: str,
        path: str,
        segment: int | str,
        form: dict[str, str],
        upstream: str,
        status: int = 200,
    ) -> float:
        auth = member.basic if path == API else member.web
        counter = counters[member.id]
        before = counter.sample()
        since = int(time())
        begin = perf_counter()
        response, peer = proxy.observe(
            method,
            member.host,
            {**auth, "Content-Type": "application/x-www-form-urlencoded"},
            f"{path}/{segment}?client=website&extra=1",
            body=urlencode(form),
        )
        duration = (perf_counter() - begin) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        activity.expect(
            user_id=member.id,
            client_id=client.id,
            query="update_subscriptions_property"
            if method == "PATCH"
            else "update_subscription_properties_backend",
            since=since,
            label=path,
        )
        reply = json.loads(response[1])
        checked.append(reply)
        if status == 200:
            assert reply == {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
        return duration

    def bulk(
        path: str,
        changes: list[tuple[int | str, str, str | bool]],
        upstream: str,
        status: int = 200,
    ) -> None:
        payload = [
            {"stream_id": stream, "property": field, "value": value}
            for stream, field, value in changes
        ]
        request(
            "POST", path, "properties", {"subscription_data": json.dumps(payload)}, upstream, status
        )

    def observed(changes: list[tuple[str, object, object]]) -> None:
        audit_rows = list(written.exclude(id__in=audit_ids).order_by("id"))
        assert len(audit_rows) == len(changes)
        subscription.refresh_from_db()
        for row, (field, old, new) in zip(audit_rows, changes, strict=True):
            audit_ids.append(row.id)
            assert row.acting_user_id == member.id
            assert row.modified_stream_id == public.id
            assert row.extra_data == {
                RealmAuditLog.OLD_VALUE: old,
                RealmAuditLog.NEW_VALUE: new,
                "property": field,
            }
            values = (
                [("in_home_view", not new), (field, new)] if field == "is_muted" else [(field, new)]
            )
            for name, value in values:
                notice = events.next()
                assert notice["users"] == [member.id]
                assert notice["event"] == {
                    "type": "subscription",
                    "op": "update",
                    "property": name,
                    "value": value,
                    "stream_id": public.id,
                }
                events.count += 1
        for field, new in {field: value for field, _, value in changes}.items():
            assert getattr(subscription, field) == new
        events.assert_empty()

    def ready() -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            available = all(
                proxy.request(
                    method,
                    member.host,
                    {"Content-Type": "application/x-www-form-urlencoded"},
                    f"{base}/{segment}",
                    body=body,
                )[0]
                in {401, 403}
                for method, base, segment, body in (
                    ("POST", API, "properties", "subscription_data=%5B%5D"),
                    ("PATCH", WEB, public.id, "property=pin_to_top&value=true"),
                )
            )
            consecutive = consecutive + 1 if available else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        Subscription.objects.filter(id=subscription.id).update(**initial)
        request("PATCH", API, public.id, {"property": "in_home_view", "value": "false"}, upstream)
        observed([("is_muted", False, True)])
        bulk(
            WEB,
            [
                (public.id, "color", "#a1B2c3"),
                (public.id, "wildcard_mentions_notify", False),
                (public.id, "desktop_notifications", True),
            ],
            upstream,
        )
        observed(
            [
                ("color", Subscription.DEFAULT_STREAM_COLOR, "#a1B2c3"),
                ("wildcard_mentions_notify", None, False),
                ("desktop_notifications", None, True),
            ]
        )
        request(
            "PATCH",
            WEB,
            public.id,
            {"property": "wildcard_mentions_notify", "value": "false"},
            upstream,
        )
        observed([("wildcard_mentions_notify", False, False)])
        bulk(
            API,
            [(public.id, "audible_notifications", True), (unsubscribed.id, "color", "#123")],
            upstream,
            400,
        )
        observed([("audible_notifications", None, True)])
        bulk(
            API,
            [(public.id, "email_notifications", False), (private.id, "color", "#123")],
            upstream,
            400,
        )
        observed([("email_notifications", None, False)])
        bulk(
            WEB,
            [(public.id, "push_notifications", True), (public.id, "color", "#invalid")],
            fallback,
            400,
        )
        observed([])
        subscription.refresh_from_db()
        assert subscription.push_notifications is None
        bulk(API, [(str(public.id), "pin_to_top", True)], fallback, 400)
        observed([])
        request("PATCH", WEB, public.id, {"property": "unknown", "value": "false"}, fallback, 400)
        bulk(API, [], upstream)
        times = []
        prior = False
        for value in (True, False, True, False, True, False):
            times.append(
                request(
                    "PATCH",
                    API,
                    public.id,
                    {"property": "pin_to_top", "value": json.dumps(value)},
                    upstream,
                )
            )
            observed([("pin_to_top", prior, value)])
            prior = value
        return median(times[2:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, checked = checked, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert checked == reference
        before = counters[member.id].sample()
        assert proxy.request("PATCH", member.host, member.basic, f"{API}/{public.id}")[0] == 502
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        bulk(WEB, [(public.id, "is_muted", False)], proxy.django_address)
        observed([("is_muted", True, False)])
        activity.assert_empty()
        counters[member.id].verify_total(31)
        assert written.count() == len(audit_ids) == 27 and events.count == 30
        print(
            f"{proxy.requests} subscription TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered owner events"
        )
        print(
            f"Median subscription PATCH over four warmed samples: Django {django_ms:.2f} ms, "
            f"Rust {rust_ms:.2f} ms"
        )
    finally:
        written.delete()
        recipient_ids = [channel.recipient_id for channel in (public, unsubscribed, private)]
        for channel in (public, unsubscribed, private):
            channel.delete()
        Recipient.objects.filter(id__in=recipient_ids).delete()

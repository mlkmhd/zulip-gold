# ruff: noqa: INP001
"""Compare default preference writes, audits and realm events over private TLS."""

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

API = "/api/v1/realm/user_settings_defaults"
WEB = "/json/realm/user_settings_defaults"
MAP = "realm-user-defaults-map.conf"
ROUTES = "realm-user-defaults-routes.conf"
CONFIG = "ZULIP_RUST_REALM_USER_DEFAULT_WRITES"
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
    from zerver.models import RealmAuditLog, RealmUserDefault, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType

    realm = admin.user.realm
    client = get_client("website")
    defaults = RealmUserDefault.objects.filter(realm=realm)
    initial = {
        "color_scheme": 1,
        "email_notifications_batching_period_seconds": 120,
        "enter_sends": True,
        "notification_sound": "zulip",
        "resolved_topic_notice_auto_read_policy": 1,
        "web_animate_image_previews": "always",
    }
    original = defaults.values(*initial).get()
    user_values = UserProfile.objects.filter(id__in=[admin.id, member.id]).order_by("id")
    original_user_values = list(user_values.values(*initial))
    recipients = set(
        UserProfile.objects.filter(realm=realm, is_active=True).values_list("id", flat=True)
    )
    audit = RealmAuditLog.objects.filter(
        realm=realm,
        acting_user=admin.user,
        event_type=AuditLogEventType.REALM_DEFAULT_USER_SETTINGS_CHANGED,
    )
    written = audit.filter(id__gt=audit.order_by("-id").values_list("id", flat=True).first() or 0)
    last_audit_id = 0
    responses: list[dict[str, object]] = []
    counts = dict.fromkeys(counters, 0)

    def request(
        route: str,
        upstream: str,
        fields: dict[str, str],
        *,
        who: Actor = admin,
        status: int = 200,
    ) -> float:
        counter = counters[who.id]
        headers = who.basic if route == API else who.web
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        reply, peer = proxy.observe(
            "PATCH",
            who.host,
            {**headers, **FORM},
            f"{route}?client=website&extra=1",
            body=urlencode(fields),
        )
        elapsed = (perf_counter() - started) * 1000
        assert (reply[0], peer) == (status, upstream), (reply[0], peer, reply[1])
        counter.record_allowed(before, reply, route, status=status)
        counts[who.id] += 1
        activity.expect(
            user_id=who.id,
            client_id=client.id,
            query="update_realm_user_settings_defaults",
            since=since,
            label=route,
        )
        body = json.loads(reply[1])
        if status == 200:
            assert body == OK
        responses.append(body)
        return elapsed

    def expect(*changes: tuple[str, object, object, object]) -> None:
        nonlocal last_audit_id
        rows = list(written.filter(id__gt=last_audit_id).order_by("id"))
        assert len(rows) == len(changes), ([row.extra_data for row in rows], changes)
        for row, (field, old, new, event_value) in zip(rows, changes, strict=True):
            last_audit_id = row.id
            assert not row.backfilled
            assert row.extra_data == {
                "property": field,
                RealmAuditLog.OLD_VALUE: old,
                RealmAuditLog.NEW_VALUE: new,
            }, row.extra_data
            event = events.next()
            users = event["users"]
            assert isinstance(users, list)
            assert set(users) == recipients
            assert event["event"] == {
                "type": "realm_user_settings_defaults",
                "op": "update",
                "property": field,
                "value": event_value,
            }
            events.count += 1
        events.assert_empty()

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("PATCH", admin.host, FORM, API, body="enter_sends=false")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        defaults.update(**initial)
        request(API, upstream, {"enter_sends": "false", "color_scheme": "2"})
        expect(("color_scheme", 1, 2, 2), ("enter_sends", True, False, False))
        request(WEB, upstream, {"enter_sends": "false", "color_scheme": "2"})
        expect()
        request(
            WEB,
            upstream,
            {
                "resolved_topic_notice_auto_read_policy": "except_followed",
                "web_animate_image_previews": "on_hover",
                "notification_sound": "none",
                "email_notifications_batching_period_seconds": "600",
            },
        )
        expect(
            ("email_notifications_batching_period_seconds", 120, 600, 600),
            ("notification_sound", "zulip", "none", "none"),
            ("resolved_topic_notice_auto_read_policy", 1, 2, "except_followed"),
            ("web_animate_image_previews", "always", "on_hover", "on_hover"),
        )
        # Django compares the resolved-topic Enum to the stored integer on every update.
        request(API, upstream, {"resolved_topic_notice_auto_read_policy": "except_followed"})
        expect(("resolved_topic_notice_auto_read_policy", 2, 2, "except_followed"))
        request(API, fallback, {"enter_sends": "true"}, who=member, status=400)
        request(
            WEB,
            fallback,
            {"email_notifications_batching_period_seconds": "0", "enter_sends": "true"},
            status=400,
        )
        request(API, fallback, {"notification_sound": "invalid"}, status=400)
        request(WEB, fallback, {"color_scheme": "99"}, status=400)
        expect()
        assert defaults.values(*initial).get() == {
            "color_scheme": 2,
            "email_notifications_batching_period_seconds": 600,
            "enter_sends": False,
            "notification_sound": "none",
            "resolved_topic_notice_auto_read_policy": 2,
            "web_animate_image_previews": "on_hover",
        }
        timings = []
        for old, new in ((False, True), (True, False)) * 3:
            timings.append(request(API, upstream, {"enter_sends": json.dumps(new)}))
            expect(("enter_sends", old, new, new))
        assert list(user_values.values(*initial)) == original_user_values
        return median(timings[2:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, responses = responses, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert responses == reference
        before = counters[admin.id].sample()
        assert (
            proxy.request(
                "PATCH", admin.host, {**admin.basic, **FORM}, API, body="enter_sends=true"
            )[0]
            == 502
        )
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        request(WEB, proxy.django_address, {"enter_sends": "true"})
        expect(("enter_sends", False, True, True))
        for user_id, counter in counters.items():
            counter.verify_total(counts[user_id])
        activity.assert_empty()
        print(
            f"{proxy.requests} realm default preference TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered realm events and audits"
        )
        print(f"Median realm default PATCH: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        defaults.update(**original)
        written.delete()

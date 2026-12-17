# ruff: noqa: INP001
"""Rehearse own settings writes, audit order and Django profile cache invalidation."""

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

API = "/api/v1/settings"
WEB = "/json/settings"
MAP = "user-settings-write-map.conf"
ROUTES = "user-settings-write-routes.conf"
CACHE_FLAG = "ZULIP_RUST_USER_SETTINGS_CACHE_MANIFEST"


def cache_environment(stage: Path) -> dict[str, str]:
    from zerver.lib.cache import KEY_PREFIX, user_profile_by_id_cache_key

    sample = cache.make_key(KEY_PREFIX + user_profile_by_id_cache_key(0))
    manifest = stage / "user-settings-cache.json"
    manifest.touch(mode=0o600)
    manifest.write_text(
        json.dumps(
            {
                "address": settings.CACHES["default"]["LOCATION"],
                "key_prefixes": [sample.removesuffix("user_profile_by_id:0")],
            }
        )
    )
    return {CACHE_FLAG: str(manifest)}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.cache import (
        cache_get,
        user_profile_by_api_key_cache_key,
        user_profile_by_id_cache_key,
    )
    from zerver.models import RealmAuditLog, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.users import get_user_profile_by_api_key, get_user_profile_by_id

    realm = member.user.realm
    client = get_client("website")
    keys = [
        user_profile_by_id_cache_key(member.id),
        user_profile_by_api_key_cache_key(member.user.api_key),
    ]
    audit = RealmAuditLog.objects.filter(
        realm=realm, event_type=AuditLogEventType.USER_SETTING_CHANGED, modified_user=member.user
    )
    written = audit.filter(id__gt=audit.order_by("-id").values_list("id", flat=True).first() or 0)
    account = UserProfile.objects.filter(id=member.id)
    fields = [
        "enter_sends",
        "send_read_receipts",
        "send_private_typing_notifications",
        "web_calendar",
        "web_font",
        "web_left_sidebar_show_avatars",
        "web_ui_version",
    ]
    original = account.values(*fields).get()
    initial = {
        **original,
        "enter_sends": True,
        "send_read_receipts": True,
        "send_private_typing_notifications": False,
    }
    results: list[dict[str, object]] = []
    audit_ids: list[int] = []

    def request(
        path: str,
        upstream: str,
        data: dict[str, str],
        *,
        suffix: str = "",
        status: int = 200,
    ) -> float:
        auth = member.basic if path == API else member.web
        counter = counters[member.id]
        before = counter.sample()
        since = int(time())
        begin = perf_counter()
        response, peer = proxy.observe(
            "PATCH",
            member.host,
            {**auth, "Content-Type": "application/x-www-form-urlencoded"},
            f"{path}{suffix}?client=website&extra=1",
            body=urlencode(data),
        )
        elapsed = (perf_counter() - begin) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        activity.expect(
            user_id=member.id,
            client_id=client.id,
            query={
                "/web_display_preferences": "update_web_display_preferences",
                "/web_ui_version": "update_web_ui_version",
            }.get(suffix, "json_change_settings"),
            since=since,
            label=path,
        )
        reply = json.loads(response[1])
        results.append(reply)
        if status == 200:
            assert reply == {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
        return elapsed

    def warm() -> None:
        get_user_profile_by_id(member.id)
        get_user_profile_by_api_key(member.user.api_key)
        assert all(cache_get(key) is not None for key in keys)

    def cold(expected: dict[str, object]) -> None:
        assert all(cache_get(key) is None for key in keys)
        row = get_user_profile_by_id(member.id)
        assert all(getattr(row, field) == value for field, value in expected.items())

    def observed(changes: list[tuple[str, bool, bool]]) -> None:
        rows = list(written.exclude(id__in=audit_ids).order_by("id"))
        assert len(rows) == len(changes)
        for row, (field, old, new) in zip(rows, changes, strict=True):
            audit_ids.append(row.id)
            assert row.acting_user_id == member.id
            assert row.extra_data == {
                "property": field,
                RealmAuditLog.OLD_VALUE: old,
                RealmAuditLog.NEW_VALUE: new,
            }
            notice = events.next()
            assert notice["users"] == [member.id]
            assert notice["event"] == {
                "type": "user_settings",
                "op": "update",
                "property": field,
                "value": new,
            }
            events.count += 1
        events.assert_empty()

    def ready() -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            available = all(
                proxy.request(
                    "PATCH",
                    member.host,
                    {"Content-Type": "application/x-www-form-urlencoded"},
                    path,
                    body="enter_sends=false",
                )[0]
                in {401, 403}
                for path in (API, WEB)
            )
            consecutive = consecutive + 1 if available else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        live = account.get()
        for field, value in initial.items():
            setattr(live, field, value)
        live.save(update_fields=fields)
        warm()
        request(
            API,
            upstream,
            {
                "send_read_receipts": "false",
                "enter_sends": "false",
                "send_private_typing_notifications": "true",
            },
        )
        observed(
            [
                ("enter_sends", True, False),
                ("send_private_typing_notifications", False, True),
                ("send_read_receipts", True, False),
            ]
        )
        cold(
            {
                "enter_sends": False,
                "send_read_receipts": False,
                "send_private_typing_notifications": True,
            }
        )
        warm()
        request(WEB, upstream, {"enter_sends": "false"}, suffix="/display")
        observed([])
        assert all(cache_get(key) is not None for key in keys)
        request(WEB, fallback, {"send_read_receipts": "invalid", "enter_sends": "true"}, status=400)
        observed([])
        assert account.get().enter_sends is False

        request(
            API,
            upstream,
            {
                "web_calendar": "persian",
                "web_font": "sahel",
                "web_left_sidebar_show_avatars": "true",
            },
            suffix="/web_display_preferences",
        )
        cold(
            {"web_calendar": "persian", "web_font": "sahel", "web_left_sidebar_show_avatars": True}
        )
        request(WEB, upstream, {"version": "modern"}, suffix="/web_ui_version")
        cold({"web_ui_version": "modern"})
        observed([])
        request(
            WEB, fallback, {"web_font": "invented"}, suffix="/web_display_preferences", status=400
        )
        timings = [
            request(
                API,
                upstream,
                {"version": "classic" if index % 2 == 0 else "modern"},
                suffix="/web_ui_version",
            )
            for index in range(6)
        ]
        observed([])
        return median(timings[2:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, results = results, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            fallback = f"{upstream} : {proxy.django_address}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, fallback)
            assert results == reference
            manifest = Path(environment[CACHE_FLAG])
            contents = manifest.read_text()
            try:
                faulty = {**json.loads(contents), "address": f"127.0.0.1:{reserve_port()}"}
                manifest.write_text(json.dumps(faulty))
                request(API, upstream, {"enter_sends": "true"}, status=503)
                assert account.get().enter_sends is False
                observed([])
            finally:
                manifest.write_text(contents)
            request(API, upstream, {"enter_sends": "true"})
            observed([("enter_sends", False, True)])
        before = counters[member.id].sample()
        assert proxy.request("PATCH", member.host, member.basic, API)[0] == 502
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        request(WEB, proxy.django_address, {"enter_sends": "false"})
        observed([("enter_sends", True, False)])
        counters[member.id].verify_total(27)
        activity.assert_empty()
        assert events.count == len(audit_ids) == 8
        print(
            f"{proxy.requests} settings TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered owner events"
        )
        print(
            f"Median UI version PATCH over four warmed samples: Django {django_ms:.2f} ms, "
            f"Rust {rust_ms:.2f} ms"
        )
    finally:
        live = account.get()
        for field, value in original.items():
            setattr(live, field, value)
        live.save(update_fields=fields)
        written.delete()

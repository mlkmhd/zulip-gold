# ruff: noqa: INP001
"""Rehearse presence updates, polling and online events over private TLS."""

from __future__ import annotations

import json
from datetime import timedelta
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/users/me/presence"
WEB = "/json/users/me/presence"
MAP = "presence-write-map.conf"
ROUTES = "presence-write-routes.conf"


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from django.conf import settings
    from django.test import override_settings
    from django.utils.timezone import now as timezone_now

    from zerver.lib.presence import (
        format_legacy_presence_dict,
        get_modern_user_presence_info,
        get_presence_dict_by_realm,
    )
    from zerver.lib.users import get_user_ids_who_can_access_user
    from zerver.models import NamedUserGroup, Subscription, UserPresence, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.presence import PresenceSequence
    from zerver.models.users import active_user_ids

    realm = member.user.realm
    client = get_client("website")
    sequence = PresenceSequence.objects.get(realm=realm)
    original_sequence = sequence.last_update_id
    rows = UserPresence.objects.filter(user_profile=member.user)
    original = rows.first()
    initial = (
        member.user.presence_enabled,
        realm.can_access_all_users_group_id,
    )
    everyone = NamedUserGroup.objects.get(realm=realm, name="role:everyone", is_system_group=True)
    members = NamedUserGroup.objects.get(realm=realm, name="role:members", is_system_group=True)
    guests = set(
        UserProfile.objects.filter(
            realm=realm, role=UserProfile.ROLE_GUEST, is_active=True
        ).values_list("id", flat=True)
    )
    assert guests
    guest_subs = Subscription.objects.filter(user_profile_id__in=guests, active=True)
    saved_subs = Subscription.objects.filter(id__in=list(guest_subs.values_list("id", flat=True)))
    listener = {
        **environment,
        "ZULIP_RUST_PRESENCE_WRITE_CONFIG": json.dumps(
            {
                "min_update_seconds": settings.PRESENCE_UPDATE_MIN_FREQ_SECONDS,
                "online_after_seconds": settings.OFFLINE_THRESHOLD_SECS
                - settings.PRESENCE_PING_INTERVAL_SECS
                - 10,
                "legacy_offset_seconds": settings.PRESENCE_LEGACY_EVENT_OFFSET_FOR_ACTIVITY_SECONDS,
                "event_limit": settings.USER_LIMIT_FOR_SENDING_PRESENCE_UPDATE_EVENTS,
                "visibility_limits": True,
            }
        ),
    }

    def request(
        path: str,
        upstream: str,
        state: str,
        *,
        ping_only: bool = True,
        status: int = 200,
        cursor: int | None = None,
        history_days: int | None = None,
        new_user_input: bool = False,
    ) -> tuple[dict[str, object], float]:
        headers = member.basic if path == API else member.web
        counter = counters[member.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        body = {"status": state, "ping_only": json.dumps(ping_only)}
        if cursor is not None:
            body["last_update_id"] = str(cursor)
        if history_days is not None:
            body["history_limit_days"] = str(history_days)
        if new_user_input:
            body["new_user_input"] = "true"
        response, peer = proxy.observe(
            "POST",
            member.host,
            {**headers, "Content-Type": "application/x-www-form-urlencoded; charset=UTF-8"},
            path + "?client=website&extra=1",
            body=urlencode(body),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        if path == API:
            activity.expect(
                user_id=member.id,
                client_id=client.id,
                query="update_active_status_backend",
                since=since,
                label=path,
            )
        else:
            activity.assert_empty()
        if new_user_input:
            method, properties, payload = events.channel.basic_get(
                "user_activity_interval", auto_ack=True
            )
            assert method is not None and not method.redelivered
            assert properties.delivery_mode == 2
            interval = json.loads(payload)
            assert since <= interval.pop("time") <= int(time())
            assert interval == {"user_profile_id": member.id}
        reply = json.loads(response[1])
        if status == 200:
            expected = {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
            if not ping_only:
                with override_settings(CAN_ACCESS_ALL_USERS_GROUP_LIMITS_PRESENCE=True):
                    presences, presence_cursor = get_presence_dict_by_realm(
                        realm,
                        slim_presence=cursor is not None,
                        last_update_id_fetched_by_client=cursor,
                        history_limit_days=history_days,
                        requesting_user_profile=member.user,
                    )
                assert since <= reply.pop("server_timestamp") <= time()
                expected.update(presences=presences, presence_last_update_id=presence_cursor)
            assert reply == expected
        return reply, elapsed

    def controls(enabled: bool, group: int) -> None:
        member.user.presence_enabled = enabled
        member.user.save(update_fields=["presence_enabled"])
        realm.can_access_all_users_group_id = group
        realm.save(update_fields=["can_access_all_users_group"])

    def check_event(row: UserPresence) -> None:
        notice = events.next()
        expected_users = get_user_ids_who_can_access_user(member.user)
        assert set(notice["users"]) == set(expected_users)
        if realm.can_access_all_users_group_id == members.id:
            assert guests.isdisjoint(expected_users)
        else:
            assert set(expected_users) == set(active_user_ids(realm.id))
        event = notice["event"]
        assert isinstance(event, dict)
        server_time = event.pop("server_timestamp")
        active = row.last_active_time or member.user.date_joined
        connected = row.last_connected_time or member.user.date_joined
        assert abs(time() - server_time) < 15
        assert event == {
            "type": "presence",
            "user_id": member.id,
            "email": member.user.email,
            "legacy_presence": {"website": format_legacy_presence_dict(active, connected)},
            "modern_presence": get_modern_user_presence_info(active, connected),
        }
        events.count += 1
        events.assert_empty()

    def latest(asserted_sequence: int) -> UserPresence:
        row = rows.get()
        sequence.refresh_from_db()
        assert row.last_update_id == sequence.last_update_id == asserted_sequence
        return row

    def replay(upstream: str, fallback: str) -> float:
        rows.delete()
        PresenceSequence.objects.filter(id=sequence.id).update(last_update_id=original_sequence)
        controls(True, everyone.id)
        request(API, upstream, "idle")
        row = latest(original_sequence + 1)
        assert row.last_active_time is None and row.last_connected_time is not None
        check_event(row)
        request(WEB, upstream, "idle")
        assert latest(original_sequence + 1).last_connected_time == row.last_connected_time
        events.assert_empty()

        request(WEB, upstream, "active", new_user_input=True)
        row = latest(original_sequence + 2)
        assert row.last_active_time == row.last_connected_time
        check_event(row)
        now = timezone_now()
        future = now + timedelta(hours=1)
        rows.update(last_active_time=future, last_connected_time=future)
        request(API, upstream, "active")
        assert latest(original_sequence + 2).last_active_time == future
        events.assert_empty()

        old = now - timedelta(hours=1)
        rows.update(last_active_time=old, last_connected_time=old)
        controls(True, members.id)
        request(API, upstream, "active")
        row = latest(original_sequence + 3)
        assert row.last_active_time == row.last_connected_time and row.last_active_time > old
        check_event(row)

        rows.update(last_active_time=old, last_connected_time=old)
        controls(False, everyone.id)
        request(WEB, upstream, "active")
        assert latest(original_sequence + 3).last_active_time == old
        events.assert_empty()
        controls(True, everyone.id)
        fresh = timezone_now()
        rows.update(last_active_time=fresh, last_connected_time=fresh)

        request(WEB, upstream, "active", ping_only=False)
        for cursor, history_days in (
            (0, 14),
            (original_sequence + 2, -1),
            (original_sequence + 3, 0),
        ):
            request(
                API,
                upstream,
                "active",
                ping_only=False,
                cursor=cursor,
                history_days=history_days,
            )
        request(API, fallback, "invalid", status=400)
        timings = [request(API, upstream, "active")[1] for _ in range(6)]
        latest(original_sequence + 3)
        events.assert_empty()
        return median(timings[2:])

    def ready(upstream: str) -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            response, peer = proxy.observe(
                "POST",
                member.host,
                {"Content-Type": "application/x-www-form-urlencoded"},
                API,
                body="status=active&ping_only=true",
            )
            consecutive = consecutive + 1 if (response[0], peer) == (401, upstream) else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    try:
        saved_subs.update(active=False)
        events.channel.queue_declare("user_activity_interval", durable=True)
        ready(proxy.django_address)
        django_ms = replay(proxy.django_address, proxy.django_address)
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")

        before = counters[member.id].sample()
        assert proxy.request("POST", member.host, member.basic, API)[0] == 502
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        consecutive = 0

        def restored() -> bool:
            nonlocal consecutive
            available = all(
                proxy.request("POST", member.host, {}, path)[0] in {401, 403} for path in (API, WEB)
            )
            consecutive = consecutive + 1 if available else 0
            return consecutive >= 3

        wait_until(restored, timeout=30)
        request(WEB, proxy.django_address, "active")
        events.assert_empty()
        activity.assert_empty()
        counters[member.id].verify_total(35)
        assert events.count == 6
        assert activity.count == 26
        print(
            f"{proxy.requests} presence TLS requests, {counters[member.id].count} quota charges, "
            f"{activity.count} HTTP activities, {events.count} online events and 2 input intervals"
        )
        print(
            f"Median quiet ping over four warmed samples: Django {django_ms:.2f} ms, "
            f"Rust {rust_ms:.2f} ms"
        )
    finally:
        saved_subs.update(active=True)
        controls(*initial)
        rows.delete()
        if original is not None:
            original.save(force_insert=True)
        PresenceSequence.objects.filter(id=sequence.id).update(last_update_id=original_sequence)

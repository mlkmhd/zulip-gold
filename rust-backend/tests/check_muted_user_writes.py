# ruff: noqa: INP001
"""Compare mute and unmute writes, unread receipts and cache invalidation over TLS."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time

from check_draft_workflow import Actor, Events
from django.conf import settings
from django.core.cache import cache
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, reserve_port, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/users/me/muted_users"
WEB = "/json/users/me/muted_users"
MAP = "muted-users-write-map.conf"
ROUTES = "muted-users-write-routes.conf"
CACHE_FLAG = "ZULIP_RUST_MUTED_USER_CACHE_MANIFEST"


def cache_environment(stage: Path) -> dict[str, str]:
    from zerver.lib.cache import KEY_PREFIX, get_muting_users_cache_key

    sample = cache.make_key(KEY_PREFIX + get_muting_users_cache_key(0))
    manifest = stage / "mute-cache.json"
    manifest.touch(mode=0o600)
    manifest.write_text(
        json.dumps(
            {
                "address": settings.CACHES["default"]["LOCATION"],
                "key_prefixes": [sample.removesuffix("muting_users_list:0")],
            }
        )
    )
    return {
        CACHE_FLAG: str(manifest),
        "ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS": str(settings.MOBILE_NOTIFICATIONS_SHARDS),
    }


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from django.utils.timezone import now as timezone_now

    from analytics.models import UserCount
    from zerver.lib.cache import cache_get, get_muting_users_cache_key
    from zerver.lib.muted_users import get_muting_users
    from zerver.lib.streams import create_stream_if_needed
    from zerver.models import Message, MutedUser, RealmAuditLog, Recipient, UserMessage, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType

    realm = admin.user.realm
    client = get_client("website")
    target_user = UserProfile.objects.get(realm=realm, delivery_email="othello@zulip.com")
    channel, _ = create_stream_if_needed(realm, "Stage three muted user proof")
    own_mutes = MutedUser.objects.filter(user_profile=member.user)
    target_mute = own_mutes.filter(muted_user=target_user)
    assert not target_mute.exists()
    initial_mutes = [
        {"id": muted_user, "timestamp": int(date_muted.timestamp())}
        for muted_user, date_muted in own_mutes.order_by("id").values_list(
            "muted_user_id", "date_muted"
        )
    ]
    initial_viewers = get_muting_users(target_user.id)
    assert member.id not in initial_viewers
    counter = counters[member.id]
    responses: list[dict[str, object]] = []
    audit = RealmAuditLog.objects.filter(
        realm=realm,
        acting_user=member.user,
        event_type__in=[AuditLogEventType.USER_MUTED, AuditLogEventType.USER_UNMUTED],
    )
    initial_audit = audit.order_by("-id").values_list("id", flat=True).first() or 0
    new_audit = audit.filter(id__gt=initial_audit)
    stats = UserCount.objects.filter(
        user=member.user, property__in=["messages_read::hour", "messages_read_interactions::hour"]
    )
    initial_stats = dict(stats.values_list("id", "value"))
    read = int(UserMessage.flags.read)
    push = int(UserMessage.flags.active_mobile_push_notification)
    message = Message.objects.create(
        sender=target_user,
        realm=realm,
        recipient_id=channel.recipient_id,
        is_channel_message=True,
        subject="Mute proof",
        content="Synthetic mute proof",
        rendered_content="<p>Synthetic mute proof</p>",
        rendered_content_version=1,
        date_sent=timezone_now(),
        sending_client=client,
    )
    row = UserMessage.objects.create(user_profile=member.user, message=message, flags=push)
    assert not target_mute.exists()

    def restore_stats() -> None:
        stats.exclude(id__in=initial_stats).delete()
        for id, value in initial_stats.items():
            stats.filter(id=id).update(value=value)

    def verify_stats(expected: int) -> None:
        totals = dict.fromkeys(["messages_read::hour", "messages_read_interactions::hour"], 0)
        for id, name, value in stats.values_list("id", "property", "value"):
            totals[name] += value - initial_stats.get(id, 0)
        assert tuple(totals.values()) == (expected, expected)

    def request(
        method: str,
        base: str,
        upstream: str,
        *,
        target: int = target_user.id,
        status: int = 200,
        error: str | None = None,
    ) -> float:
        path = f"{base}/{target}?client=website&extra=1"
        auth = member.basic if base == API else member.web
        since = int(time())
        before = counter.sample()
        begin = perf_counter()
        response, peer = proxy.observe(method, member.host, auth, path)
        elapsed = (perf_counter() - begin) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        activity.expect(
            user_id=member.id,
            client_id=client.id,
            query="mute_user" if method == "POST" else "unmute_user",
            since=since,
            label=path,
        )
        payload = json.loads(response[1])
        if status != 503:
            responses.append(payload)
        if error is not None:
            assert payload["msg"] == error
        if status == 200:
            assert payload == {"result": "success", "msg": ""}
        return elapsed

    def event(data: dict[str, object]) -> None:
        notice = events.next()
        assert notice["users"] == [member.id]
        assert notice["event"] == data, notice["event"]
        events.count += 1

    def check_mute(mute: bool, *, mark_read: bool = False) -> None:
        if mark_read:
            event(
                {
                    "type": "update_message_flags",
                    "op": "add",
                    "operation": "add",
                    "flag": "read",
                    "messages": [message.id],
                    "all": False,
                }
            )
        payload = list(initial_mutes)
        if mute:
            persisted = target_mute.get()
            payload.append(
                {"id": target_user.id, "timestamp": int(persisted.date_muted.timestamp())}
            )
        else:
            assert not target_mute.exists()
        event({"type": "muted_users", "muted_users": payload})
        assert cache_get(get_muting_users_cache_key(target_user.id)) is None
        assert get_muting_users(target_user.id) == (
            initial_viewers | {member.id} if mute else initial_viewers
        )

    def ready() -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            response = proxy.request("POST", member.host, {}, f"{API}/{target_user.id}")
            consecutive = consecutive + 1 if response[0] == 401 else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        new_audit.delete()
        restore_stats()
        UserMessage.objects.filter(id=row.id).update(flags=push)
        assert get_muting_users(target_user.id) == initial_viewers
        request("POST", WEB, upstream, target=member.id, status=400, error="Cannot mute self")
        request("POST", API, upstream)
        check_mute(True, mark_read=True)
        row.refresh_from_db()
        assert int(row.flags) == read
        verify_stats(1)
        request("POST", WEB, upstream, status=400, error="User already muted")
        request("DELETE", API, upstream)
        check_mute(False)
        request("DELETE", WEB, upstream, status=400, error="User is not muted")
        request("POST", API, fallback, target=2147483647, status=400, error="No such user")
        samples = []
        for iteration in range(6):
            mute = iteration % 2 == 0
            samples.append(request("POST" if mute else "DELETE", WEB if mute else API, upstream))
            check_mute(mute)
        expected = [
            (AuditLogEventType.USER_MUTED, {"muted_user_id": target_user.id}),
            (AuditLogEventType.USER_UNMUTED, {"unmuted_user_id": target_user.id}),
        ] * 4
        assert list(new_audit.order_by("id").values_list("event_type", "extra_data")) == expected
        verify_stats(1)
        events.assert_empty()
        return median(samples[2:])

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
            manifest = Path(environment[CACHE_FLAG])
            previous = manifest.read_text()
            broken = json.loads(previous)
            broken["address"] = f"127.0.0.1:{reserve_port()}"
            manifest.write_text(json.dumps(broken))
            try:
                request("POST", WEB, upstream, status=503)
                assert not target_mute.exists() and new_audit.count() == 8
                events.assert_empty()
            finally:
                manifest.write_text(previous)
        before = counter.sample()
        assert proxy.request("POST", member.host, member.basic, f"{API}/{target_user.id}")[0] == 502
        assert counter.sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        request("POST", WEB, proxy.django_address)
        check_mute(True)
        counter.verify_total(26)
        activity.assert_empty()
        events.assert_empty()
        assert events.count == 19
        print(
            f"{proxy.requests} mute TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered owner events"
        )
        print(f"Median warmed mute/unmute: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        target_mute.delete()
        restore_stats()
        new_audit.delete()
        message.delete()
        recipient = channel.recipient_id
        channel.delete()
        Recipient.objects.filter(id=recipient).delete()

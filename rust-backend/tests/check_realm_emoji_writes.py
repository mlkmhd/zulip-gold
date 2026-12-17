# ruff: noqa: INP001
"""Rehearse audited realm emoji deactivation with a shared cache and private TLS."""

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

API = "/api/v1/realm/emoji"
WEB = "/json/realm/emoji"
MAP = "realm-emoji-write-map.conf"
ROUTES = "realm-emoji-write-routes.conf"
CACHE_FLAG = "ZULIP_RUST_REALM_EMOJI_CACHE_MANIFEST"


def cache_environment(stage: Path) -> dict[str, str]:
    from zerver.lib.cache import KEY_PREFIX
    from zerver.models.realm_emoji import get_all_custom_emoji_for_realm_cache_key

    sample = cache.make_key(KEY_PREFIX + get_all_custom_emoji_for_realm_cache_key(0))
    manifest = stage / "realm-emoji-cache.json"
    manifest.touch(mode=0o600)
    manifest.write_text(
        json.dumps(
            {
                "address": settings.CACHES["default"]["LOCATION"],
                "key_prefixes": [sample.removesuffix("realm_emoji:0")],
            }
        )
    )
    return {CACHE_FLAG: str(manifest), "ZULIP_RUST_EMOJI_URL_BASE": "/user_avatars/"}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.cache import cache_get
    from zerver.models import RealmAuditLog, RealmEmoji, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.realm_emoji import (
        get_all_custom_emoji_for_realm,
        get_all_custom_emoji_for_realm_cache_key,
        get_all_custom_emoji_for_realm_uncached,
    )

    realm = admin.user.realm
    client = get_client("website")
    saved = RealmEmoji.objects.filter(realm=realm, name__startswith="stage3-emoji-proof-")
    assert not saved.exists()
    audit = RealmAuditLog.objects.filter(
        realm=realm, event_type=AuditLogEventType.REALM_EMOJI_REMOVED
    )
    written = audit.filter(id__gt=audit.order_by("-id").values_list("id", flat=True).first() or 0)
    audience = set(
        UserProfile.objects.filter(realm=realm, is_active=True).values_list("id", flat=True)
    )
    key = get_all_custom_emoji_for_realm_cache_key(realm.id)

    def request(
        path: str,
        name: str,
        person: Actor,
        upstream: str,
        status: int = 200,
    ) -> tuple[dict[str, object], float]:
        auth = person.basic if path == API else person.web
        counter = counters[person.id]
        before = counter.sample()
        since = int(time())
        begin = perf_counter()
        response, peer = proxy.observe(
            "DELETE", person.host, auth, f"{path}/{name}?client=website&extra=1"
        )
        elapsed = (perf_counter() - begin) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        activity.expect(
            user_id=person.id,
            client_id=client.id,
            query="delete_emoji",
            since=since,
            label=path,
        )
        reply = json.loads(response[1])
        if status == 200:
            assert reply == {"result": "success", "msg": ""}
        return reply, elapsed

    def seed(suffix: str, person: Actor, *, animated: bool = False) -> RealmEmoji:
        return saved.create(
            realm=realm,
            name=f"stage3-emoji-proof-{suffix}",
            author=person.user,
            is_animated=animated,
            file_name=f"{suffix}-proof.{'gif' if animated else 'png'}",
        )

    def deactivate(path: str, emoji: RealmEmoji, actor: Actor, upstream: str) -> float:
        before = get_all_custom_emoji_for_realm(realm.id)
        assert before[str(emoji.id)]["deactivated"] is False
        assert cache_get(key) == (before,)
        _, duration = request(path, emoji.name, actor, upstream)
        expected = get_all_custom_emoji_for_realm_uncached(realm.id)
        assert expected[str(emoji.id)] == {**before[str(emoji.id)], "deactivated": True}
        assert get_all_custom_emoji_for_realm(realm.id) == expected
        assert cache_get(key) == (expected,)
        row = written.latest("id")
        assert row.acting_user_id == actor.id
        assert row.extra_data == {"deactivated_emoji": expected[str(emoji.id)]}
        notice = events.next()
        assert set(notice["users"]) == audience
        assert notice["event"] == {
            "type": "realm_emoji",
            "op": "update_one",
            "emoji_id": str(emoji.id),
            "data": {"deactivated": True},
            "realm_emoji": expected,
        }
        events.count += 1
        return duration

    def replay(upstream: str, fallback: str) -> tuple[list[dict[str, object]], float]:
        author_owned = seed("own", member, animated=True)
        owned_by_admin = seed("admin", admin)
        replies = [request(API, owned_by_admin.name, member, fallback, 400)[0]]
        deactivate(WEB, author_owned, member, upstream)
        replies.append(request(API, author_owned.name, admin, fallback, 404)[0])
        timings = [
            deactivate(
                API if index % 2 == 0 else WEB,
                seed(f"measure-{index}", member),
                admin,
                upstream,
            )
            for index in range(6)
        ]
        events.assert_empty()
        saved.delete()
        return replies, median(timings[2:])

    def ready(name: str) -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            available = all(
                proxy.request("DELETE", admin.host, {}, f"{path}/{name}")[0] in {401, 403}
                for path in (API, WEB)
            )
            consecutive = consecutive + 1 if available else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    try:
        ready("stage3-emoji-proof-own")
        expected, django_ms = replay(proxy.django_address, proxy.django_address)
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            fallback = f"{upstream} : {proxy.django_address}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready("stage3-emoji-proof-own")
            actual, rust_ms = replay(upstream, fallback)
            assert actual == expected
            emoji = seed("cache", member)
            manifest = Path(environment[CACHE_FLAG])
            original = manifest.read_text()
            try:
                faulty = {**json.loads(original), "address": f"127.0.0.1:{reserve_port()}"}
                manifest.write_text(json.dumps(faulty))
                before = written.count()
                request(API, emoji.name, admin, upstream, 503)
                emoji.refresh_from_db()
                assert not emoji.deactivated
                assert written.count() == before
                events.assert_empty()
            finally:
                manifest.write_text(original)
            deactivate(API, emoji, admin, upstream)
        before = counters[admin.id].sample()
        assert proxy.request("DELETE", admin.host, admin.basic, f"{API}/{emoji.name}")[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready(emoji.name)
        deactivate(WEB, seed("restore", admin), admin, proxy.django_address)
        events.assert_empty()
        activity.assert_empty()
        counters[admin.id].verify_total(17)
        counters[member.id].verify_total(4)
        assert events.count == written.count() == 16
        print(
            f"{proxy.requests} realm emoji TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered emoji events"
        )
        print(
            f"Median emoji DELETE over four warmed samples: Django {django_ms:.2f} ms, "
            f"Rust {rust_ms:.2f} ms"
        )
    finally:
        saved.delete()
        written.delete()

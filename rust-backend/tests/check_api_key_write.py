# ruff: noqa: INP001
"""Compare API key rotation, authentication cache entries, audit and push cleanup."""

from __future__ import annotations

import json
from base64 import b64encode
from pathlib import Path
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING

from check_draft_workflow import Actor, Events
from django.conf import settings
from django.core.cache import cache
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import UserProfile

OWN = "/api/v1/users/me/api_key/regenerate"
MAP = "api-key-write-map.conf"
ROUTES = "api-key-write-routes.conf"
CONFIG = "ZULIP_RUST_API_KEY_CACHE_MANIFEST"
QUEUE = "deferred_work"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
OK = {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}


def cache_environment(stage: Path) -> dict[str, str]:
    from zerver.lib.cache import KEY_PREFIX, user_profile_by_id_cache_key

    sample = cache.make_key(KEY_PREFIX + user_profile_by_id_cache_key(0))
    manifest = stage / "api-key-cache.json"
    manifest.touch(mode=0o600)
    manifest.write_text(
        json.dumps(
            {
                "address": settings.CACHES["default"]["LOCATION"],
                "key_prefixes": [sample.removesuffix("user_profile_by_id:0")],
                "cross_realm_bot_emails": sorted(settings.CROSS_REALM_BOT_EMAILS),
            }
        )
    )
    return {CONFIG: str(manifest)}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.actions.create_user import do_create_user
    from zerver.lib.cache import (
        bot_dicts_in_realm_cache_key,
        cache_delete,
        cache_get,
        user_profile_by_api_key_cache_key,
        user_profile_by_id_cache_key,
    )
    from zerver.lib.utils import has_api_key_format
    from zerver.models import Device, RealmAuditLog, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.users import (
        get_bot_dicts_in_realm,
        get_user_profile_by_api_key,
        get_user_profile_by_id,
    )

    realm = member.user.realm
    client = get_client("website")
    bot = do_create_user(
        email="stage-three-key-rotation-bot@example.invalid",
        password=None,
        realm=realm,
        full_name="Stage three key rotation bot",
        bot_type=UserProfile.DEFAULT_BOT,
        bot_owner=member.user,
        acting_user=None,
    )
    original_own = member.user.api_key
    original_bot = bot.api_key
    audit = RealmAuditLog.objects.filter(
        realm=realm,
        modified_user_id__in=[member.id, bot.id],
        event_type=AuditLogEventType.USER_API_KEY_CHANGED,
    )
    initial_audit = audit.values_list("id", flat=True).last() or 0
    previous_audit = initial_audit
    assert events.channel.queue_declare(QUEUE, durable=True).method.message_count == 0
    assert not Device.objects.filter(user_id__in=[member.id, bot.id]).exists()
    counts = dict.fromkeys(counters, 0)
    errors: list[dict[str, object]] = []
    jobs = 0

    def basic(user: UserProfile, key: str) -> dict[str, str]:
        encoded = b64encode(f"{user.delivery_email}:{key}".encode()).decode()
        return {"Authorization": f"Basic {encoded}"}

    def restore(user: UserProfile, original: str) -> None:
        user.refresh_from_db()
        if user.api_key == original:
            return
        cache_delete(user_profile_by_api_key_cache_key(user.api_key))
        user.api_key = original
        user.save(update_fields=["api_key"])

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", member.host, FORM, OWN, body="")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def bot_path(web: bool) -> str:
        root = "/json" if web else "/api/v1"
        return f"{root}/bots/{bot.id}/api_key/regenerate"

    def request(
        route: str,
        upstream: str,
        who: Actor,
        headers: dict[str, str],
        status: int,
    ) -> tuple[dict[str, object], float]:
        counter = counters[who.id]
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        response, peer = proxy.observe(
            "POST",
            who.host,
            {**headers, **FORM},
            f"{route}?client=website&extra=1",
            body="",
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer)
        counter.record_allowed(before, response, route, status=status)
        counts[who.id] += 1
        activity.expect(
            user_id=who.id,
            client_id=client.id,
            query="regenerate_api_key" if route == OWN else "regenerate_bot_api_key",
            since=since,
            label=route,
        )
        if status == 200:
            assert "no-store" in (response[2]["Cache-Control"] or "")
        return json.loads(response[1]), elapsed

    def rotate(route: str, upstream: str, who: Actor, target: UserProfile) -> float:
        nonlocal jobs, previous_audit
        target.refresh_from_db()
        old = target.api_key
        get_user_profile_by_id(target.id)
        get_user_profile_by_api_key(old)
        if target.is_bot:
            get_bot_dicts_in_realm(realm)
            assert cache_get(bot_dicts_in_realm_cache_key(realm.id)) is not None
        old_key = user_profile_by_api_key_cache_key(old)
        id_key = user_profile_by_id_cache_key(target.id)
        assert cache_get(old_key) is not None and cache_get(id_key) is not None
        own_device = Device.objects.create(user=target)
        headers = who.web if route.startswith("/json/") else basic(who.user, who.user.api_key)
        payload, elapsed = request(route, upstream, who, headers, 200)
        new = payload.pop("api_key")
        assert isinstance(new, str) and has_api_key_format(new) and new != old
        assert payload == OK
        target.refresh_from_db()
        assert target.api_key == new
        assert not Device.objects.filter(id=own_device.id).exists()
        assert cache_get(old_key) is None and cache_get(id_key) is None
        if target.is_bot:
            assert cache_get(bot_dicts_in_realm_cache_key(realm.id)) is None
        try:
            get_user_profile_by_api_key(old)
        except UserProfile.DoesNotExist:
            pass
        else:
            raise AssertionError("old credential remained active")
        assert get_user_profile_by_api_key(new).id == target.id
        row = audit.filter(id__gt=previous_audit).get()
        previous_audit = row.id
        assert row.acting_user_id == who.id and row.modified_user_id == target.id
        assert row.extra_data == {}
        _, props, body = events.channel.basic_get(QUEUE, auto_ack=True)
        assert props is not None and props.delivery_mode == 2 and body is not None
        assert json.loads(body) == {
            "type": "clear_push_device_tokens",
            "user_profile_id": target.id,
        }
        jobs += 1
        events.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        restore(member.user, original_own)
        restore(bot, original_bot)
        rotate(OWN, upstream, member, member.user)
        # The web-only session cannot rotate the human user's own API key.
        assert (
            proxy.request("POST", member.host, member.web, OWN.replace("/api/v1", "/json"))[0]
            == 404
        )
        assert proxy.request("POST", member.host, member.web, OWN)[0] == 401
        rotate(bot_path(False), upstream, member, bot)
        rotate(bot_path(True), upstream, admin, bot)
        bot.can_create_users = True
        bot.save(update_fields=["can_create_users"])
        reply, _ = request(bot_path(True), fallback, admin, admin.web, 400)
        errors.append(reply)
        bot.can_create_users = False
        bot.save(update_fields=["can_create_users"])
        samples = [rotate(bot_path(False), upstream, member, bot) for _ in range(5)]
        return median(samples[1:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, errors = errors, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert errors == reference
        before = counters[admin.id].sample()
        assert proxy.request("POST", admin.host, admin.web, bot_path(True))[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        rotate(bot_path(True), proxy.django_address, admin, bot)
        for user_id, counter in counters.items():
            counter.verify_total(counts[user_id])
        activity.assert_empty()
        print(
            f"{proxy.requests} key rotation TLS requests, {activity.count} quota charges and activities, {jobs} push cleanup jobs and audit records"
        )
        print(f"Median bot key rotation: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        restore(member.user, original_own)
        Device.objects.filter(user_id__in=[member.id, bot.id]).delete()
        RealmAuditLog.objects.filter(modified_user=bot).delete()
        audit.filter(id__gt=initial_audit).delete()
        bot.delete()

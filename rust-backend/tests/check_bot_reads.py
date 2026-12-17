# ruff: noqa: INP001
"""Rehearse bot views without printing API keys in the test output."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time

from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/bots"
WEB = "/json/bots"
MAP = "bot-reads-map.conf"
ROUTES = "bot-reads-routes.conf"


def avatar_settings(directory: Path) -> None:
    from django.conf import settings

    from zerver.management.commands.export_rust_alert_word_cache import lowercase_tables

    directory.mkdir(mode=0o700)
    (directory / "static").mkdir()
    files = {
        "policy.json": json.dumps(
            {
                "system_bot_emails": sorted(settings.CROSS_REALM_BOT_EMAILS),
                "welcome_email": settings.WELCOME_BOT,
                "notification_email": settings.NOTIFICATION_BOT,
                "gateway_email": settings.EMAIL_GATEWAY_BOT,
                "gravatar_enabled": settings.ENABLE_GRAVATAR,
                "gravatar_overrides": settings.GRAVATAR_REALM_OVERRIDE,
                "default_avatar_uri": settings.DEFAULT_AVATAR_URI,
                "static_url": settings.STATIC_URL,
                "upload": {"kind": "local"},
            }
        ),
        "avatar-salt": settings.AVATAR_SALT,
        "tzdata.zi": Path("/usr/share/zoneinfo/tzdata.zi").read_text(),
        "lowercase.json": json.dumps(lowercase_tables()),
        "staticfiles.json": json.dumps({"version": "1.1", "paths": {}}),
    }
    for name, value in files.items():
        path = directory / name
        path.touch(mode=0o600)
        path.write_text(value)


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from django.db.models import QuerySet

    from zerver.lib.create_user import create_user
    from zerver.models import Stream, UserProfile
    from zerver.models.clients import get_client

    realm = admin.user.realm
    stream = Stream.objects.filter(realm=realm, deactivated=False).first()
    assert stream is not None
    avatar_dir = Path(environment["ZULIP_RUST_DJANGO_SECRET_KEY_FILE"]).parent / "avatar"
    avatar_settings(avatar_dir)
    listener = {
        name: value for name, value in environment.items() if name != "ZULIP_RUST_WEB_POST_SCHEME"
    }
    listener["ZULIP_RUST_OWN_PROFILE_PILOT_DIR"] = str(avatar_dir)
    synthetic: QuerySet[UserProfile] = UserProfile.objects.filter(
        realm=realm, delivery_email__startswith="stage-three-bot-"
    )
    assert not synthetic.exists()

    def bot(owner: Actor, name: str, *, active: bool = True) -> UserProfile:
        return create_user(
            f"stage-three-bot-{name}@example.invalid",
            None,
            realm,
            f"Synthetic stage-three bot {name}",
            bot_type=UserProfile.DEFAULT_BOT,
            bot_owner=owner.user,
            active=active,
            avatar_source=UserProfile.AVATAR_FROM_GRAVATAR,
            default_sending_stream=stream,
        )

    def request(
        route: str,
        upstream: str,
        *,
        viewer: Actor = admin,
        status: int = 200,
        method: str = "GET",
    ) -> tuple[dict[str, object], float]:
        headers = viewer.basic if route.startswith(API) else viewer.web
        counter = counters[viewer.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            method, viewer.host, headers, route + "?client=website&extra=1"
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, route)
        counter.record_allowed(before, response, route, status=status)
        activity.expect(
            user_id=viewer.id,
            client_id=get_client("website").id,
            query="get_bots_backend" if route in (API, WEB) else "get_bot_api_key",
            since=since,
            label=route,
        )
        if status == 200:
            assert "no-store" in (response[2]["Cache-Control"] or "")
        if method == "HEAD":
            assert not response[1]
            return {}, elapsed
        payload = json.loads(response[1])
        if status != 200:
            assert "api_key" not in payload and "bots" not in payload
        return payload, elapsed

    def replay(upstream: str) -> tuple[list[dict[str, object]], float]:
        replies = [
            request(API, upstream)[0],
            request(WEB, upstream, viewer=member)[0],
            request(f"{API}/{admin_bot.id}/api_key", upstream)[0],
            request(f"{WEB}/{member_bot.id}/api_key", upstream, viewer=member)[0],
            request(f"{API}/{inactive_bot.id}/api_key", upstream)[0],
            request(f"{API}/{admin_bot.id}/api_key", upstream, viewer=member, status=400)[0],
            request(f"{API}/{protected_bot.id}/api_key", upstream, status=400)[0],
            request(f"{API}/{protected_bot.id}/api_key", upstream, viewer=member, status=400)[0],
            request(f"{WEB}/{foreign_bot.id}/api_key", upstream, status=400)[0],
            request(f"{API}/{member.id}/api_key", upstream, status=400)[0],
            request(f"{WEB}/{admin_bot.id}/api_key", upstream, method="HEAD")[0],
        ]
        assert any(row["username"] == admin_bot.email for row in replies[0]["bots"])
        assert all(row["username"] != inactive_bot.email for row in replies[0]["bots"])
        assert replies[2]["api_key"] == admin_bot.api_key
        assert replies[3]["api_key"] == member_bot.api_key
        assert replies[4]["api_key"] == inactive_bot.api_key
        timings = [
            request(f"{API}/{target}/api_key", upstream)[1]
            for target in (admin_bot.id, member_bot.id) * 3
        ]
        return replies, median(timings[2:])

    def ready(upstream: str) -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            response, peer = proxy.observe("GET", member.host, {}, API)
            consecutive = consecutive + 1 if (response[0], peer) == (401, upstream) else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    try:
        admin_bot = bot(admin, "admin")
        member_bot = bot(member, "member")
        inactive_bot = bot(admin, "inactive", active=False)
        protected_bot = bot(member, "protected")
        synthetic.filter(id=protected_bot.id).update(can_create_users=True)
        foreign_bot = UserProfile.objects.exclude(realm=realm).filter(is_bot=True).first()
        assert foreign_bot is not None
        ready(proxy.django_address)
        expected, django_ms = replay(proxy.django_address)
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            actual, rust_ms = replay(upstream)
            assert actual == expected

        before = counters[admin.id].sample()
        assert proxy.request("GET", admin.host, admin.basic, API)[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready(proxy.django_address)
        request(f"{WEB}/{admin_bot.id}/api_key", proxy.django_address)
        counters[admin.id].verify_total(27)
        counters[member.id].verify_total(8)
        events.assert_empty()
        activity.assert_empty()
        print(f"{proxy.requests} bot TLS requests, {activity.count} quota charges and activities")
        print(
            f"Median bot key GET over four warmed samples: Django {django_ms:.2f} ms, "
            f"Rust {rust_ms:.2f} ms"
        )
    finally:
        synthetic.delete()

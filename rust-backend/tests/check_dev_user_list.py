# ruff: noqa: INP001
"""Verify the development-only user directory on a disposable database."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter

from check_draft_workflow import Actor, Events
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_DEV_USER_LIST_CONFIG"
MAP = "dev-user-list-map.conf"
ROUTES = "dev-user-list-routes.conf"
PATH = "/api/v1/dev_list_users"


def directory_environment(stage: Path) -> dict[str, str]:
    from zerver.models import Realm
    from zproject.backends import dev_auth_enabled

    assert settings.TEST_SUITE and settings.DEVELOPMENT and not settings.PRODUCTION
    path = stage / "dev-user-list-config.json"
    path.touch(mode=0o600)
    path.write_text(
        json.dumps(
            {
                "development": settings.DEVELOPMENT,
                "production": settings.PRODUCTION,
                "dev_auth_backend": dev_auth_enabled(),
                "realm_urls": {realm.id: realm.url for realm in Realm.objects.all()},
            }
        )
    )
    return {CONFIG: str(path)}


def exercise(
    proxy: PrivateReadProxy,
    actor: Actor,
    peer: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.views.development.dev_login import get_dev_users

    users = get_dev_users()
    expected = {
        "result": "success",
        "msg": "",
        "direct_admins": [
            {"email": user.delivery_email, "realm_url": user.realm.url}
            for user in users
            if user.is_realm_admin
        ],
        "direct_users": [
            {"email": user.delivery_email, "realm_url": user.realm.url}
            for user in users
            if not user.is_realm_admin
        ],
    }
    assert expected["direct_admins"] and expected["direct_users"]
    assert len({user.realm_id for user in users}) > 1
    snapshots: list[object] = []
    listener = {
        key: value for key, value in environment.items() if key != "ZULIP_RUST_WEB_POST_SCHEME"
    }

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("HEAD", actor.host, {}, PATH)[0]
            consecutive = consecutive + 1 if status == 200 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(method: str, upstream: str, *, web_auth: bool = False) -> float:
        start = perf_counter()
        response, address = proxy.observe(method, actor.host, peer.web if web_auth else {}, PATH)
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], address) == (200, upstream), (response[0], address)
        if method == "HEAD":
            assert response[1] == b""
        else:
            assert json.loads(response[1]) == expected
        snapshots.append(
            {
                name: response[2][name]
                for name in ("Content-Type", "Content-Language", "Vary", "Cache-Control")
            }
        )
        return elapsed

    def replay(upstream: str) -> float:
        return median(
            (
                request("GET", upstream),
                request("HEAD", upstream),
                request("GET", upstream, web_auth=True),
            )
        )

    ready()
    django_ms = replay(proxy.django_address)
    recorded, snapshots = snapshots, []
    with rust_http_service(listener) as port:
        upstream = f"127.0.0.1:{port}"
        proxy.enable_routes((ROUTES,), port)
        ready()
        rust_ms = replay(upstream)
        assert recorded == snapshots, (recorded, snapshots)
    proxy.disable_route(ROUTES)
    ready()
    request("GET", proxy.django_address)
    for counter in counters.values():
        assert counter.sample().arrival is None
    activity.assert_empty()
    events.assert_empty()
    print(
        f"{proxy.requests} development user list TLS requests, {len(users)} synthetic directory entries, no quota or activity writes"
    )
    print(f"Median development user list: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")

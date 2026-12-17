# ruff: noqa: INP001
"""Rehearse local-storage realm export reads over the private TLS proxy."""

from __future__ import annotations

import argparse
import json
import os
import socket
import tempfile
from pathlib import Path
from statistics import median
from time import perf_counter, time

import django
from check_draft_workflow import Actor, actor
from django.conf import settings
from django.utils.timezone import now
from read_activity_fixture import (
    ActivityObserver,
    private_activity_broker,
    rust_activity_environment,
)
from read_proxy_fixture import (
    PrivateReadProxy,
    ReadResult,
    compare_read_headers,
    private_read_proxy,
    validate_fixture,
    validate_local_root,
    verify_private_database,
    wait_until,
)
from read_quota_fixture import QuotaCounter, private_redis, rust_quota_environment

from zerver.lib.test_rust_http import rust_http_service

ROOT = Path(__file__).resolve().parents[2]
API = "/api/v1/export/realm?client=website&extra=1"
WEB = "/json/export/realm?client=website&extra=1"
MAP = "realm-exports-map.conf"
ROUTES = "realm-exports-routes.conf"


def stable_headers(result: ReadResult) -> ReadResult:
    status, body, headers, expires = result
    fields = {
        key: value
        for key, value in headers.items()
        if key not in {"X-RateLimit-Remaining", "X-RateLimit-Reset"}
    }
    return status, body, fields, expires


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.export import get_realm_exports_serialized
    from zerver.models import RealmExport, UserProfile
    from zerver.models.clients import get_client

    client = get_client("website")
    realm = admin.user.realm
    foreign = UserProfile.objects.filter(realm__string_id="zephyr", is_bot=False).first()
    assert foreign is not None
    requested = now()
    rows = RealmExport.objects.bulk_create(
        [
            RealmExport(
                realm=realm,
                acting_user=admin.user,
                date_requested=requested,
                status=status,
                type=kind,
                **fields,
            )
            for status, kind, fields in (
                (RealmExport.STARTED, RealmExport.EXPORT_PUBLIC, {}),
                (
                    RealmExport.SUCCEEDED,
                    RealmExport.EXPORT_FULL_WITH_CONSENT,
                    {
                        "export_path": "/exports/synthetic.tar.gz",
                    },
                ),
                (
                    RealmExport.DELETED,
                    RealmExport.EXPORT_FULL_WITHOUT_CONSENT,
                    {
                        "date_deleted": now(),
                    },
                ),
                (RealmExport.FAILED, RealmExport.EXPORT_PUBLIC, {"date_failed": now()}),
                (RealmExport.REQUESTED, RealmExport.EXPORT_PUBLIC, {}),
                (RealmExport.EXPORT_FROM_PRIOR_SERVER, RealmExport.EXPORT_PUBLIC, {}),
            )
        ]
        + [
            RealmExport(
                realm=realm,
                acting_user=None,
                date_requested=requested,
                status=RealmExport.SUCCEEDED,
                export_path="/exports/synthetic-shell.tar.gz",
            ),
            RealmExport(
                realm=foreign.realm,
                acting_user=foreign,
                date_requested=requested,
                status=RealmExport.SUCCEEDED,
                export_path="/exports/synthetic-foreign.tar.gz",
            ),
        ]
    )
    expected = get_realm_exports_serialized(realm)
    assert all(row["id"] not in (rows[-2].id, rows[-1].id) for row in expected)
    assert next(row for row in expected if row["id"] == rows[1].id)["export_url"] == (
        f"{realm.url}/exports/synthetic.tar.gz"
    )

    def request(
        path: str,
        person: Actor,
        upstream: str,
        *,
        method: str = "GET",
    ) -> tuple[ReadResult, float]:
        headers = person.basic if path == API else person.web
        counter = counters[person.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(method, person.host, headers, path)
        elapsed = (perf_counter() - start) * 1000
        expected_status = 200 if person == admin else 400
        assert (response[0], peer) == (expected_status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=expected_status)
        activity.expect(
            user_id=person.id,
            client_id=client.id,
            query="get_realm_exports",
            since=since,
            label=path,
        )
        if method == "HEAD":
            assert response[1] == b""
        elif person == admin:
            assert json.loads(response[1]) == {"result": "success", "msg": "", "exports": expected}
        else:
            assert json.loads(response[1]) == {
                "result": "error",
                "msg": "Must be an organization administrator",
                "code": "UNAUTHORIZED_PRINCIPAL",
            }
        return response, elapsed

    def ready(upstream: str) -> None:
        def unauthenticated() -> bool:
            response, peer = proxy.observe("GET", admin.host, {}, API)
            return (response[0], peer) == (401, upstream)

        wait_until(unauthenticated, timeout=30)

    def replay(upstream: str) -> tuple[list[ReadResult], float]:
        results = [
            request(path, person, upstream, method=method)[0]
            for path in (API, WEB)
            for person in (admin, member)
            for method in ("GET", "HEAD")
        ]
        samples = [request(API, admin, upstream)[1] for _ in range(10)]
        return results, median(samples[2:])

    try:
        ready(proxy.django_address)
        reference, django_ms = replay(proxy.django_address)
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            actual, rust_ms = replay(upstream)
            for got, want in zip(actual, reference, strict=True):
                compare_read_headers(stable_headers(got), stable_headers(want), "realm export read")
            for path in (API, WEB):
                options, peer = proxy.observe("OPTIONS", admin.host, {}, path)
                assert (options[0], peer) == (204, proxy.django_address)

            # An old path with no leading slash stays with Django. Verify
            # that the internal redirect charges quota and activity once.
            rows[1].export_path = "legacy-synthetic.tar.gz"
            rows[1].save(update_fields=["export_path"])
            expected = get_realm_exports_serialized(realm)
            request(API, admin, f"{upstream} : {proxy.django_address}")

        before = counters[admin.id].sample()
        assert proxy.request("GET", admin.host, admin.basic, API)[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        stable = 0

        def restored() -> bool:
            nonlocal stable
            response, peer = proxy.observe("GET", admin.host, {}, API)
            stable = stable + 1 if (response[0], peer) == (401, proxy.django_address) else 0
            return stable >= 3

        wait_until(restored, timeout=30)
        request(WEB, admin, proxy.django_address)
        activity.assert_empty()
        counters[admin.id].verify_total(30)
        counters[member.id].verify_total(8)
        print(
            f"{proxy.requests} realm export TLS requests and {activity.count} quota charges and activities"
        )
        print(
            f"Median export GET over eight warmed samples: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms"
        )
    finally:
        RealmExport.objects.filter(id__in=[row.id for row in rows]).delete()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", type=Path, required=True)
    for tool in ("nginx", "uwsgi", "venv", "openssl", "rabbitmq-server", "epmd", "redis-server"):
        parser.add_argument(f"--{tool}", type=Path, required=True)
    args = parser.parse_args()
    root = args.fixture_root.resolve(strict=True)
    validate_local_root(root)
    if socket.if_nameindex() != [(1, "lo")]:
        raise RuntimeError("the fixture requires private loopback networking")
    if any(name.startswith("ZULIP_RUST_") and name != "ZULIP_RUST_HTTP_BIN" for name in os.environ):
        raise RuntimeError("use a scrubbed environment with only ZULIP_RUST_HTTP_BIN configured")
    validate_fixture(root)
    django.setup()
    verify_private_database()
    if settings.LOCAL_UPLOADS_DIR is None:
        raise RuntimeError("the fixture requires local upload storage")
    from zerver.models import UserProfile

    admin = UserProfile.objects.get(realm__string_id="zulip", delivery_email="iago@zulip.com")
    member = UserProfile.objects.get(realm=admin.realm, delivery_email="hamlet@zulip.com")
    assert admin.is_realm_admin and not member.is_realm_admin
    with (
        tempfile.TemporaryDirectory(prefix="exports-", dir=root) as temporary,
        actor(admin) as admin_actor,
        actor(member) as member_actor,
    ):
        stage = Path(temporary)
        secret = stage / "signing-key"
        secret.touch(mode=0o600)
        secret.write_text(settings.SECRET_KEY)
        with (
            private_redis(stage, args.redis_server) as (redis, quota),
            private_activity_broker(stage / "broker", args.rabbitmq_server, args.epmd) as (
                broker,
                channel,
            ),
            private_read_proxy(
                ROOT,
                stage,
                args.nginx,
                args.uwsgi,
                args.venv,
                (MAP,),
                openssl_bin=args.openssl,
                quota=quota,
                activity=broker,
            ) as proxy,
        ):
            exercise(
                proxy,
                admin_actor,
                member_actor,
                ActivityObserver(channel, broker.shards),
                {user.id: QuotaCounter(redis, quota, user.id) for user in (admin, member)},
                {
                    "ZULIP_RUST_LOCAL_EXPORT_ORIGINS": json.dumps(
                        {admin.realm_id: admin.realm.url}
                    ),
                    "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(secret),
                    "ZULIP_RUST_DJANGO_AUTH_BACKENDS": json.dumps(settings.AUTHENTICATION_BACKENDS),
                    "ZULIP_RUST_SESSION_COOKIE_NAME": settings.SESSION_COOKIE_NAME,
                    "ZULIP_RUST_CSRF_COOKIE_NAME": settings.CSRF_COOKIE_NAME,
                    "ZULIP_RUST_CLIENT_IP_SOURCE": "proxy",
                    **rust_activity_environment(broker),
                    **rust_quota_environment(quota),
                },
            )


if __name__ == "__main__":
    main()

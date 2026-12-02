# ruff: noqa: INP001
"""Rehearse the opt-in self-profile reads through disposable nginx and RabbitMQ."""

import json
import os
import socket
import time
from pathlib import Path

import django
from django.conf import settings
from read_activity_fixture import (
    ActivityObserver,
    private_activity_broker,
    rust_activity_environment,
)
from read_proxy_fixture import (
    PrivateQuota,
    private_read_proxy,
    validate_fixture,
    validate_local_root,
    wait_until,
)

from zerver.lib.test_rust_http import rust_http_service


def main() -> None:
    root = Path(os.environ["ZULIP_OWN_PROFILE_FIXTURE_ROOT"]).resolve(strict=True)
    validate_local_root(root)
    assert socket.if_nameindex() == [(1, "lo")]
    django.setup()
    validate_fixture(root)
    from zerver.models.clients import get_client

    expected_query = "get_profile_backend"
    fixture = json.loads((root / "profile-private-transport.json").read_text())
    local = [c for c in fixture["cases"] if c["host"] == "zulip.testserver"]
    basic = next(c for c in local if c["route"].startswith("/api/"))
    basic_shard = json.loads(basic["body"])["user_id"] % 2
    session = next(
        c
        for c in local
        if c["route"].startswith("/json/") and json.loads(c["body"])["user_id"] % 2 != basic_shard
    )
    cases = [basic, session]
    client_ids = {name: get_client(name).id for name in ("ZulipMobile", "website")}
    venv = Path(os.environ["OWN_PROFILE_FIXTURE_VENV"])
    directory = root / "own-profile-ingress"
    directory.mkdir(mode=0o700)

    with (
        private_activity_broker(
            root / "profile-broker",
            Path("/usr/lib/rabbitmq/bin/rabbitmq-server"),
            Path("/usr/bin/epmd"),
        ) as (broker, channel),
        private_read_proxy(
            Path.cwd(),
            directory,
            Path("/usr/sbin/nginx"),
            venv / "bin/uwsgi",
            venv,
            ("own-profile-map.conf",),
            openssl_bin=Path("/usr/bin/openssl"),
            quota=PrivateQuota(6379, 60, 200),
            activity=broker,
            browser_login=True,
        ) as proxy,
    ):
        observer = ActivityObserver(channel, broker.shards)
        rust_env = {
            "ZULIP_RUST_OWN_PROFILE_PILOT_DIR": str(root / "profile-pilot"),
            "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(root / "profile-synthetic-session-signing"),
            "ZULIP_RUST_DJANGO_AUTH_BACKENDS": json.dumps(settings.AUTHENTICATION_BACKENDS),
            "ZULIP_RUST_SESSION_COOKIE_NAME": settings.SESSION_COOKIE_NAME,
            "ZULIP_RUST_CSRF_COOKIE_NAME": settings.CSRF_COOKIE_NAME,
            "ZULIP_RUST_REDIS_URL": f"redis+unix://{root}/profile-redis.sock",
            "ZULIP_RUST_RATE_LIMIT_RULES": "[[60,200]]",
            "ZULIP_LOCALE_DIR": str(Path.cwd() / "locale"),
            **rust_activity_environment(broker),
        }
        api = cases[0]
        api_path = api["route"].split("?")[0]

        def ready(target: str) -> None:
            observed = None

            def at_target() -> bool:
                nonlocal observed
                result, peer = proxy.observe("GET", api["host"], {}, api_path)
                observed = (result[0], peer)
                return peer == target and result[0] < 500

            try:
                wait_until(at_target, timeout=12)
            except RuntimeError as error:
                raise RuntimeError(f"profile ingress readiness: {observed}") from error

        def check_reads(target: str, phase: str) -> None:
            for case, client_name in zip(cases, ("ZulipMobile", "website"), strict=True):
                path = case["route"] + "?ignored_example=1&client=" + client_name
                fixture_body = json.loads(case["body"])
                for method in ("GET", "HEAD"):
                    since = int(time.time())
                    result, peer = proxy.observe(method, case["host"], case["transport"], path)
                    assert (peer, result[0]) == (target, 200), (phase, method, peer, result[0])
                    if method == "HEAD":
                        assert not result[1]
                    elif phase == "Rust opt-in":
                        assert result[1] == case["body"].encode()
                    else:
                        assert json.loads(result[1]) == fixture_body
                    observer.expect(
                        user_id=fixture_body["user_id"],
                        client_id=client_ids[client_name],
                        query=expected_query,
                        since=since,
                        label=f"{phase}, {method}, {client_name}",
                    )
            observer.assert_empty()
            print(
                f"{phase}: Basic + session GET/HEAD, 4 exact activity records on their expected shards.",
                flush=True,
            )

        def non_reads() -> None:
            result, peer = proxy.observe("OPTIONS", api["host"], {}, api_path)
            assert peer == proxy.django_address and result[0] == 204
            # Deliberately anonymous: verifies upstream choice without exercising a write.
            result, peer = proxy.observe("DELETE", api["host"], {}, api_path)
            assert peer == proxy.django_address and result[0] in (400, 401, 403), result[0]
            observer.assert_empty()

        ready(proxy.django_address)
        check_reads(proxy.django_address, "Django default")
        with rust_http_service(rust_env) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes(("own-profile-routes.conf",), port, upstreams_per_route=2)
            ready(upstream)
            check_reads(upstream, "Rust opt-in")
            non_reads()
        failed, peer = proxy.observe("GET", api["host"], api["transport"], api["route"])
        assert peer == upstream and failed[0] == 502
        assert json.loads(failed[1]) == json.loads(proxy.error_body())
        observer.assert_empty()
        print("Rust stopped: HTTP 502, no silent fallback or activity.", flush=True)
        proxy.disable_route("own-profile-routes.conf")
        ready(proxy.django_address)
        check_reads(proxy.django_address, "Django restored")
        non_reads()
        assert observer.count == 12
        print(
            "Verified 12 activity records and Django retained OPTIONS and anonymous DELETE.",
            flush=True,
        )


if __name__ == "__main__":
    main()

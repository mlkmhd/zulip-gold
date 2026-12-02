# ruff: noqa: INP001
"""Rehearse the opt-in peer-profile reads through disposable nginx and RabbitMQ."""

import json
import os
import socket
import time
from pathlib import Path

import django
import redis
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
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import request_test_http, rust_http_service


def main() -> None:
    root = Path(os.environ["ZULIP_OWN_PROFILE_FIXTURE_ROOT"]).resolve(strict=True)
    validate_local_root(root)
    assert socket.if_nameindex() == [(1, "lo")]
    django.setup()
    validate_fixture(root)
    from zerver.models.clients import get_client

    expected_query = "get_user_by_email"
    fixture = json.loads((root / "peer-profile-http.json").read_text())
    cases = []
    for label, alias in (
        ("public-stored-for-admin", "/api/"),
        ("public-stored-for-guest", "/json/"),
    ):
        case = next(
            c for c in fixture["cases"] if c.get("label") == label and c["path"].startswith(alias)
        )
        assert case["host"] == "zulip.testserver" and case["body"]["user"]["avatar_source"] == "J"
        cases.append({**case, "route": case["path"], "transport": case["headers"]})
    quota = PrivateQuota(6379, 2000, 200)
    db = redis.Redis(host="127.0.0.1", port=quota.port, socket_timeout=1)
    counters = {case["viewer"]: QuotaCounter(db, quota, case["viewer"]) for case in cases}
    counter = counters[cases[0]["viewer"]]
    assert len(counters) == 2
    headers_by_case = {}
    client_ids = {name: get_client(name).id for name in ("ZulipMobile", "website")}
    venv = Path(os.environ["OWN_PROFILE_FIXTURE_VENV"])
    directory = root / "peer-email-ingress"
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
            ("peer-email-map.conf",),
            openssl_bin=Path("/usr/bin/openssl"),
            quota=quota,
            activity=broker,
            browser_login=True,
        ) as proxy,
    ):
        observer = ActivityObserver(channel, broker.shards)
        rust_env = {
            "ZULIP_RUST_PEER_EMAIL_PILOT_DIR": str(root / "peer-avatar-policy"),
            "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(root / "peer-profile-fixture-signing"),
            "ZULIP_RUST_DJANGO_AUTH_BACKENDS": json.dumps(settings.AUTHENTICATION_BACKENDS),
            "ZULIP_RUST_SESSION_COOKIE_NAME": settings.SESSION_COOKIE_NAME,
            "ZULIP_RUST_CSRF_COOKIE_NAME": settings.CSRF_COOKIE_NAME,
            "ZULIP_RUST_REDIS_URL": f"redis+unix://{root}/profile-redis.sock",
            "ZULIP_RUST_RATE_LIMIT_RULES": "[[2000,200]]",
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
                raise RuntimeError(f"peer-profile ingress readiness: {observed}") from error

        def check_reads(target: str, phase: str) -> None:
            for case, client_name in zip(cases, ("ZulipMobile", "website"), strict=True):
                path = case["route"] + "&client=" + client_name
                for method in ("GET", "HEAD"):
                    current = counters[case["viewer"]]
                    before = current.sample()
                    since = int(time.time())
                    result, peer = proxy.observe(method, case["host"], case["transport"], path)
                    assert (peer, result[0]) == (target, 200), (phase, method, peer, result[0])
                    key = (client_name, method)
                    headers = result[2]
                    compared = {
                        name: frozenset((headers[name] or "").lower().strip().split(", "))
                        for name in ("Content-Type", "Content-Language", "Cache-Control", "Vary")
                    }
                    if phase == "Django default":
                        headers_by_case[key] = compared
                    else:
                        assert compared == headers_by_case[key], (phase, key, compared)
                    if method == "HEAD":
                        assert not result[1]
                    else:
                        actual = json.loads(result[1])
                        assert actual == case["body"], (phase, client_name, sorted(actual))
                    current.record_allowed(before, result, f"{phase} {client_name} {method}")
                    observer.expect(
                        user_id=case["viewer"],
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
            for method in ("PATCH", "DELETE"):
                result, peer = proxy.observe(method, api["host"], {}, api_path)
                assert peer == proxy.django_address and result[0] in (400, 401, 403, 405), result[0]
            alternate, upstream = proxy.observe(
                "GET", api["host"], {}, f"/api/v1/users/{api['body']['user']['user_id']}"
            )
            assert upstream == proxy.django_address and alternate[0] in (400, 401, 403, 404)
            observer.assert_empty()

        ready(proxy.django_address)
        check_reads(proxy.django_address, "Django default")
        config_name = "ZULIP_RUST_PEER_EMAIL_PILOT_DIR"
        with rust_http_service(
            {key: value for key, value in rust_env.items() if key != config_name}
        ) as off:
            assert request_test_http(off, "GET", api["host"], api["transport"], api_path)[0] == 404
        with rust_http_service(rust_env) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes(("peer-email-routes.conf",), port, upstreams_per_route=2)
            ready(upstream)
            check_reads(upstream, "Rust opt-in")
            non_reads()
        before = counter.sample()
        failed, peer = proxy.observe("GET", api["host"], api["transport"], api["route"])
        assert peer == upstream and failed[0] == 502
        assert json.loads(failed[1]) == json.loads(proxy.error_body())
        assert counter.sample().arrival == before.arrival
        observer.assert_empty()
        print("Rust stopped: HTTP 502, no silent fallback or activity.", flush=True)
        proxy.disable_route("peer-email-routes.conf")
        ready(proxy.django_address)
        check_reads(proxy.django_address, "Django restored")
        non_reads()
        assert observer.count == 12
        for current in counters.values():
            current.verify_total(6)
        print(
            "Verified 12 activity records and 12 Redis quota charges; Django retained OPTIONS and anonymous PATCH/DELETE.",
            flush=True,
        )


if __name__ == "__main__":
    main()

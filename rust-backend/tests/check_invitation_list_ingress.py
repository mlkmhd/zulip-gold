# ruff: noqa: INP001
"""Rehearse opt-in invitation reads through disposable nginx and RabbitMQ."""

import json
import os
import socket
import time
from base64 import b64encode
from pathlib import Path

import django
import redis
from django.conf import settings
from django.core.management import call_command
from django.test import Client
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
    from zerver.models import UserProfile
    from zerver.models.clients import get_client
    from zerver.tests.invitation_list_reference import capture

    expected_query = "get_user_invites"

    reference = root / "invitation-reference.json"
    capture(reference)
    rows = json.loads(reference.read_text())
    assert len(rows) == 6
    cases = []
    for index, case in enumerate(rows):
        if case["status"] != 200 or index not in (0, 2):
            continue
        actor = UserProfile.objects.get(id=case["viewer_id"])
        path = "/api/v1/invites" if index == 0 else "/json/invites"
        if index == 0:
            token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
            transport = {"Authorization": f"Basic {token}"}
        else:
            browser = Client()
            browser.force_login(actor)
            name = settings.SESSION_COOKIE_NAME
            transport = {"Cookie": f"{name}={browser.cookies[name].value}"}
        cases.append(
            {
                "host": actor.realm.host,
                "viewer": actor.id,
                "route": path + "?fixture=1",
                "transport": transport,
                "body": case["payload"],
            }
        )
    assert len(cases) == 2
    policy = root / "invitation-policy.json"
    call_command("export_rust_public_settings", policy)
    signing = root / "invitation-fixture-signing"
    signing.write_text(settings.SECRET_KEY, encoding="utf-8")

    quota = PrivateQuota(6379, 2000, 200)
    db = redis.Redis(host="127.0.0.1", port=quota.port, socket_timeout=1)
    counters = {case["viewer"]: QuotaCounter(db, quota, case["viewer"]) for case in cases}
    counter = counters[cases[0]["viewer"]]
    assert len(counters) == 2
    headers_by_case = {}
    client_ids = {name: get_client(name).id for name in ("ZulipMobile", "website")}
    venv = Path(os.environ["OWN_PROFILE_FIXTURE_VENV"])
    directory = root / "invitation-list-ingress-final"
    directory.mkdir(mode=0o700)

    with (
        private_activity_broker(
            root / "profile-broker-final",
            Path("/usr/lib/rabbitmq/bin/rabbitmq-server"),
            Path("/usr/bin/epmd"),
        ) as (broker, channel),
        private_read_proxy(
            Path.cwd(),
            directory,
            Path("/usr/sbin/nginx"),
            venv / "bin/uwsgi",
            venv,
            ("invitation-list-map.conf",),
            openssl_bin=Path("/usr/bin/openssl"),
            quota=quota,
            activity=broker,
            browser_login=True,
        ) as proxy,
    ):
        observer = ActivityObserver(channel, broker.shards)
        rust_env = {
            "ZULIP_RUST_INVITATION_READ_POLICY": str(policy),
            "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(signing),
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
                raise RuntimeError(f"invitation-list ingress readiness: {observed}") from error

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
            for method in ("POST", "DELETE"):
                result, peer = proxy.observe(method, api["host"], {}, api_path)
                assert peer == proxy.django_address and result[0] in (400, 401, 403, 405), result[0]
            observer.assert_empty()

        denied_headers = {}

        def check_denials(target: str, phase: str) -> None:
            for index in (3, 4):
                case = rows[index]
                actor = UserProfile.objects.get(id=case["viewer_id"])
                token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
                transport = {"Authorization": f"Basic {token}"}
                since = int(time.time())
                result, peer = proxy.observe(
                    "GET", actor.realm.host, transport, "/api/v1/invites?client=ZulipMobile"
                )
                assert (peer, result[0]) == (target, 400), (phase, index, result[0])
                assert json.loads(result[1]) == case["payload"], (phase, index)
                assert result[2]["X-RateLimit-Limit"] is not None, (phase, index)
                observed = {
                    name: frozenset((result[2][name] or "").lower().strip().split(", "))
                    for name in ("Content-Type", "Content-Language", "Cache-Control", "Vary")
                }
                if phase == "Django default":
                    denied_headers[index] = observed
                else:
                    assert observed == denied_headers[index], (phase, index, observed)
                observer.expect(
                    user_id=actor.id,
                    client_id=client_ids["ZulipMobile"],
                    query=expected_query,
                    since=since,
                    label=f"{phase}, denied fixture role {index}",
                )
            observer.assert_empty()

        ready(proxy.django_address)
        check_reads(proxy.django_address, "Django default")
        check_denials(proxy.django_address, "Django default")
        config_name = "ZULIP_RUST_INVITATION_READ_POLICY"
        with rust_http_service(
            {key: value for key, value in rust_env.items() if key != config_name}
        ) as off:
            assert request_test_http(off, "GET", api["host"], api["transport"], api_path)[0] == 404
        with rust_http_service(rust_env) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes(("invitation-list-routes.conf",), port, upstreams_per_route=2)
            ready(upstream)
            check_reads(upstream, "Rust opt-in")
            check_denials(upstream, "Rust opt-in")
            non_reads()
        before = counter.sample()
        failed, peer = proxy.observe("GET", api["host"], api["transport"], api["route"])
        assert peer == upstream and failed[0] == 502
        assert json.loads(failed[1]) == json.loads(proxy.error_body())
        assert counter.sample().arrival == before.arrival
        observer.assert_empty()
        print("Rust stopped: HTTP 502, no silent fallback or activity.", flush=True)
        proxy.disable_route("invitation-list-routes.conf")
        ready(proxy.django_address)
        check_reads(proxy.django_address, "Django restored")
        non_reads()
        assert observer.count == 16
        for current in counters.values():
            current.verify_total(6)
        print(
            "Verified 16 activity records, 12 successful Redis quota charges, matching guest/bot errors, and Django OPTIONS and writes.",
            flush=True,
        )


if __name__ == "__main__":
    main()

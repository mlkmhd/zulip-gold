# ruff: noqa: INP001
"""Check Basic and session user-topic writes and rollback over private TLS."""

from __future__ import annotations

import argparse
import json
import os
import socket
import tempfile
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

import django
from check_draft_workflow import Actor, Events, actor
from check_scheduled_message_workflow import shared_cache
from django.conf import settings
from read_activity_fixture import (
    ActivityObserver,
    private_activity_broker,
    rust_activity_environment,
)
from read_proxy_fixture import (
    PrivateReadProxy,
    private_read_proxy,
    validate_fixture,
    validate_local_root,
    verify_private_database,
    wait_until,
)
from read_quota_fixture import QuotaCounter, private_redis, rust_quota_environment

from zerver.lib.test_rust_http import rust_http_service

ROOT = Path(__file__).resolve().parents[2]
API = "/api/v1/user_topics?client=website"
WEB = "/json/user_topics?client=website"
LEGACY_API = "/api/v1/users/me/subscriptions/muted_topics?client=website"
LEGACY_WEB = "/json/users/me/subscriptions/muted_topics?client=website"
MAP = "user-topics-write-map.conf"
ROUTES = "user-topics-write-routes.conf"


def exercise(
    proxy: PrivateReadProxy,
    owner: Actor,
    events: Events,
    activity: ActivityObserver,
    counter: QuotaCounter,
    environment: dict[str, str],
) -> None:
    from zerver.lib.user_topics import get_topic_mutes
    from zerver.models import Stream, UserTopic
    from zerver.models.clients import get_client

    stream = Stream.objects.get(realm=owner.user.realm, name="Denmark")
    foreign = Stream.objects.exclude(realm=owner.user.realm).order_by("id").first()
    assert foreign is not None
    topics = UserTopic.objects.filter(user_profile_id=owner.id, stream=stream)
    assert not topics.exists()
    website = get_client("website").id

    def request(
        path: str,
        fields: dict[str, int | str],
        upstream: str,
        status: int = 200,
    ) -> tuple[dict[str, object], float]:
        headers = owner.basic if path == API else owner.web
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "POST",
            owner.host,
            {**headers, "Content-Type": "application/x-www-form-urlencoded"},
            path,
            body=urlencode(fields),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        activity.expect(
            user_id=owner.id,
            client_id=website,
            query="update_user_topic",
            since=since,
            label=path,
        )
        return json.loads(response[1]), elapsed

    def update(
        path: str,
        topic: str,
        policy: int,
        upstream: str,
        *,
        stored_topic: str | None,
        changed: bool = True,
    ) -> float:
        since = int(time())
        reply, elapsed = request(
            path,
            {"stream_id": stream.id, "topic": topic, "visibility_policy": policy, "extra": "1"},
            upstream,
        )
        assert reply == {
            "result": "success",
            "msg": "",
            "ignored_parameters_unsupported": ["extra"],
        }
        row = None
        if stored_topic is None:
            assert not topics.filter(topic_name__iexact=topic).exists()
        else:
            row = topics.get(topic_name=stored_topic)
            assert row.visibility_policy == policy and row.recipient_id == stream.recipient_id
        if changed:
            assert events.next() == {
                "event": {"type": "muted_topics", "muted_topics": get_topic_mutes(owner.user)},
                "users": [owner.id],
            }
            notice = events.next()
            event = notice["event"]
            assert isinstance(event, dict)
            stamp = event["last_updated"]
            assert isinstance(stamp, int)
            if row is not None:
                assert stamp == int(row.last_updated.timestamp())
            else:
                assert since <= stamp <= int(time())
            assert notice == {
                "event": {
                    "type": "user_topic",
                    "stream_id": stream.id,
                    "topic_name": "" if topic == "general chat" else topic,
                    "last_updated": stamp,
                    "visibility_policy": policy,
                },
                "users": [owner.id],
            }
            events.count += 2
        events.assert_empty()
        return elapsed

    def replay(upstream: str) -> tuple[list[dict[str, object]], float]:
        no_csrf = {name: value for name, value in owner.web.items() if name != "X-CSRFToken"}
        before_csrf = counter.sample()
        denied, peer = proxy.observe(
            "POST",
            owner.host,
            {**no_csrf, "Content-Type": "application/x-www-form-urlencoded"},
            WEB,
            body=urlencode({"stream_id": stream.id, "topic": "Denied", "visibility_policy": 1}),
        )
        assert (denied[0], peer) == (403, upstream)
        assert counter.sample().arrival == before_csrf.arrival and not topics.exists()
        events.assert_empty()
        activity.assert_empty()

        update(API, "Persian عنوان", 1, upstream, stored_topic="Persian عنوان")
        before = topics.get(topic_name="Persian عنوان").last_updated
        update(WEB, "PERSIAN عنوان", 1, upstream, stored_topic="Persian عنوان", changed=False)
        assert topics.get(topic_name="Persian عنوان").last_updated == before
        update(API, "general chat", 1, upstream, stored_topic="")
        update(WEB, "PERSIAN عنوان", 3, upstream, stored_topic="Persian عنوان")
        update(WEB, "", 0, upstream, stored_topic=None)
        update(API, "persian عنوان", 0, upstream, stored_topic=None)
        update(WEB, "Persian عنوان", 0, upstream, stored_topic=None, changed=False)

        errors: list[dict[str, object]] = []
        for path in (API, WEB):
            for fields in (
                {"topic": "example", "visibility_policy": 1},
                {"stream_id": "true", "topic": "example", "visibility_policy": 1},
                {"stream_id": stream.id, "topic": "س" * 61, "visibility_policy": 1},
                {"stream_id": stream.id, "topic": "example", "visibility_policy": "false"},
                {"stream_id": stream.id, "topic": "example", "visibility_policy": 9},
                {"stream_id": foreign.id, "topic": "example", "visibility_policy": 0},
                {"stream_id": 2**80, "topic": "example", "visibility_policy": 1},
            ):
                error, _ = request(path, fields, upstream, 400)
                errors.append(error)
            events.assert_empty()
        assert not topics.exists()

        update(API, "Archive preference", 2, upstream, stored_topic="Archive preference")
        stream.deactivated = True
        stream.save(update_fields=["deactivated"])
        try:
            denied, _ = request(
                WEB,
                {"stream_id": stream.id, "topic": "Archive preference", "visibility_policy": 3},
                upstream,
                400,
            )
            errors.append(denied)
            events.assert_empty()
            assert topics.get(topic_name="Archive preference").visibility_policy == 2
            update(WEB, "Archive preference", 0, upstream, stored_topic=None)
        finally:
            stream.deactivated = False
            stream.save(update_fields=["deactivated"])

        samples = []
        for index in range(10):
            topic = f"Synthetic preference benchmark {index}"
            elapsed = update(API, topic, 2, upstream, stored_topic=topic)
            if index >= 2:
                samples.append(elapsed)
            update(WEB, topic, 0, upstream, stored_topic=None)
        assert not topics.exists()
        return errors, median(samples)

    def ready(upstream: str) -> None:
        def unauthenticated_post() -> bool:
            response, peer = proxy.observe("POST", owner.host, {}, API)
            return response[0] == 401 and peer == upstream

        wait_until(unauthenticated_post, timeout=30)

    ready(proxy.django_address)
    expected, django_ms = replay(proxy.django_address)
    with rust_http_service(environment) as port:
        upstream = f"127.0.0.1:{port}"
        proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
        ready(upstream)
        actual, rust_ms = replay(upstream)
        assert actual == expected
        update(
            WEB, "Retained through rollback", 1, upstream, stored_topic="Retained through rollback"
        )

    prior = counter.sample()
    response = proxy.request("POST", owner.host, owner.basic, API)
    assert response[0] == 502 and counter.sample().arrival == prior.arrival
    events.assert_empty()
    proxy.disable_route(ROUTES)
    stable = 0

    def restored() -> bool:
        nonlocal stable
        if all(proxy.request("POST", owner.host, {}, path)[0] in {401, 403} for path in (API, WEB)):
            stable += 1
        else:
            stable = 0
        return stable >= 3

    wait_until(restored, timeout=30)
    update(WEB, "Retained through rollback", 0, proxy.django_address, stored_topic=None)
    assert not topics.exists()
    activity.assert_empty()
    counter.verify_total(90)
    assert events.count == 112
    print(
        f"{proxy.requests} TLS requests, {activity.count} quota charges and activities, {events.count} ordered owner events"
    )
    print(
        f"Median preference POST over eight warmed samples: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms"
    )


def exercise_legacy(
    proxy: PrivateReadProxy,
    owner: Actor,
    events: Events,
    activity: ActivityObserver,
    counter: QuotaCounter,
    environment: dict[str, str],
) -> None:
    from zerver.lib.user_topics import get_topic_mutes
    from zerver.models import Stream, UserTopic
    from zerver.models.clients import get_client

    stream = Stream.objects.get(realm=owner.user.realm, name="Denmark")
    foreign = Stream.objects.exclude(realm=owner.user.realm).order_by("id").first()
    assert foreign is not None
    preferences = UserTopic.objects.filter(user_profile_id=owner.id, stream=stream)
    assert not preferences.exists()
    website = get_client("website").id

    def request(
        path: str,
        fields: dict[str, int | str],
        upstream: str,
        status: int = 200,
    ) -> tuple[dict[str, object], float]:
        headers = owner.basic if path == LEGACY_API else owner.web
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "PATCH",
            owner.host,
            {**headers, "Content-Type": "application/x-www-form-urlencoded"},
            path,
            body=urlencode(fields),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        activity.expect(
            user_id=owner.id,
            client_id=website,
            query="update_muted_topic",
            since=since,
            label=path,
        )
        return json.loads(response[1]), elapsed

    def update(
        path: str,
        fields: dict[str, int | str],
        upstream: str,
        *,
        changed: bool = True,
    ) -> float:
        since = int(time())
        reply, elapsed = request(path, {**fields, "extra": 1}, upstream)
        assert reply == {
            "result": "success",
            "msg": "",
            "ignored_parameters_unsupported": ["extra"],
        }
        name = fields["topic"]
        assert isinstance(name, str)
        topic = "" if name == "general chat" else name
        policy = UserTopic.VisibilityPolicy
        row = preferences.filter(topic_name__iexact=topic).first()
        if fields["op"] == "add":
            assert row is not None
            assert (row.visibility_policy, row.recipient_id) == (policy.MUTED, stream.recipient_id)
        else:
            assert row is None
        if changed:
            assert events.next() == {
                "event": {"type": "muted_topics", "muted_topics": get_topic_mutes(owner.user)},
                "users": [owner.id],
            }
            notice = events.next()
            event = notice["event"]
            assert isinstance(event, dict)
            stamp = event["last_updated"]
            assert isinstance(stamp, int)
            if row is not None:
                assert stamp == int(row.last_updated.timestamp())
            else:
                assert since <= stamp <= int(time())
            assert notice == {
                "event": {
                    "type": "user_topic",
                    "stream_id": stream.id,
                    "topic_name": topic,
                    "last_updated": stamp,
                    "visibility_policy": policy.MUTED if fields["op"] == "add" else policy.INHERIT,
                },
                "users": [owner.id],
            }
            events.count += 2
        events.assert_empty()
        return elapsed

    def replay(upstream: str, invalid_form_upstream: str) -> tuple[list[dict[str, object]], float]:
        update(LEGACY_API, {"op": "add", "topic": "عنوان", "stream": " dEnMARK "}, upstream)
        stamp = preferences.get(topic_name="عنوان").last_updated
        update(
            LEGACY_WEB,
            {"op": "add", "topic": "عنوان", "stream_id": stream.id},
            upstream,
            changed=False,
        )
        assert preferences.get(topic_name="عنوان").last_updated == stamp
        update(LEGACY_WEB, {"op": "add", "topic": "general chat", "stream_id": stream.id}, upstream)
        update(LEGACY_API, {"op": "remove", "topic": "", "stream": "denmark"}, upstream)
        errors: list[dict[str, object]] = []
        stream.deactivated = True
        stream.save(update_fields=["deactivated"])
        try:
            errors.append(
                request(
                    LEGACY_API, {"op": "add", "topic": "عنوان", "stream": "denmark"}, upstream, 400
                )[0]
            )
            update(LEGACY_WEB, {"op": "remove", "topic": "عنوان", "stream_id": stream.id}, upstream)
            update(
                LEGACY_API,
                {"op": "remove", "topic": "عنوان", "stream": "denmark"},
                upstream,
                changed=False,
            )
        finally:
            stream.deactivated = False
            stream.save(update_fields=["deactivated"])
        for path in (LEGACY_API, LEGACY_WEB):
            errors.extend(
                request(path, fields, upstream, 400)[0]
                for fields in (
                    {"op": "add", "topic": "test", "stream": "absent"},
                    {"op": "remove", "topic": "test", "stream_id": foreign.id},
                )
            )
            errors.extend(
                request(path, fields, invalid_form_upstream, 400)[0]
                for fields in (
                    {"op": "add", "topic": "test"},
                    {"op": "add", "topic": "test", "stream": "Denmark", "stream_id": stream.id},
                    {"op": "remove", "topic": "test", "stream_id": "true"},
                    {"op": "invalid", "topic": "test", "stream": "Denmark"},
                )
            )
        samples = []
        for index in range(6):
            fields = {"topic": f"Synthetic mute benchmark {index}", "stream_id": stream.id}
            elapsed = update(LEGACY_API, {"op": "add", **fields}, upstream)
            if index >= 2:
                samples.append(elapsed)
            update(LEGACY_WEB, {"op": "remove", **fields}, upstream)
        assert not preferences.exists()
        events.assert_empty()
        return errors, median(samples)

    wait_until(lambda: proxy.request("OPTIONS", owner.host, {}, LEGACY_API)[0] == 204, timeout=30)
    expected, django_ms = replay(proxy.django_address, proxy.django_address)
    with rust_http_service(environment) as port:
        upstream = f"127.0.0.1:{port}"
        proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
        fields = {"op": "add", "topic": "Rollback mute", "stream_id": stream.id}

        def unauthenticated_patch() -> bool:
            response, peer = proxy.observe(
                "PATCH",
                owner.host,
                {"Content-Type": "application/x-www-form-urlencoded"},
                LEGACY_API,
                body=urlencode(fields),
            )
            return (response[0], peer) == (401, upstream)

        wait_until(unauthenticated_patch, timeout=30)
        before = counter.sample()
        denied = proxy.observe(
            "PATCH",
            owner.host,
            {
                **{name: value for name, value in owner.web.items() if name != "X-CSRFToken"},
                "Content-Type": "application/x-www-form-urlencoded",
            },
            LEGACY_WEB,
            body=urlencode(fields),
        )
        assert (denied[0][0], denied[1]) == (403, upstream), denied
        assert counter.sample().arrival == before.arrival and not preferences.exists()
        events.assert_empty()
        activity.assert_empty()
        actual, rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
        assert actual == expected
        update(LEGACY_WEB, fields, upstream)

    before = counter.sample()
    assert proxy.request("PATCH", owner.host, owner.basic, LEGACY_API)[0] == 502
    assert counter.sample().arrival == before.arrival
    proxy.disable_route(ROUTES)
    stable = 0

    def restored() -> bool:
        nonlocal stable
        if all(
            proxy.request("PATCH", owner.host, {}, path)[0] in {401, 403}
            for path in (LEGACY_API, LEGACY_WEB)
        ):
            stable += 1
        else:
            stable = 0
        return stable >= 3

    wait_until(restored, timeout=30)
    update(
        LEGACY_API,
        {"op": "remove", "topic": "Rollback mute", "stream_id": stream.id},
        proxy.django_address,
    )
    assert not preferences.exists()
    activity.assert_empty()
    counter.verify_total(64)
    assert events.count == 68
    print(
        f"{proxy.requests} legacy PATCH TLS requests, {activity.count} quota charges and activities, {events.count} ordered owner events"
    )
    print(
        f"Median mute PATCH over four warmed samples: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms"
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", type=Path, required=True)
    parser.add_argument("--legacy", action="store_true", help="check the deprecated mute endpoint")
    for tool in (
        "nginx",
        "uwsgi",
        "venv",
        "openssl",
        "rabbitmq-server",
        "epmd",
        "redis-server",
        "memcached",
    ):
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
    from zerver.models import UserProfile

    user = UserProfile.objects.get(realm__string_id="zulip", delivery_email="hamlet@zulip.com")
    with (
        tempfile.TemporaryDirectory(prefix="user-topic-", dir=root) as temporary,
        actor(user) as owner,
    ):
        stage = Path(temporary)
        secret = stage / "signing-key"
        secret.touch(mode=0o600)
        secret.write_text(settings.SECRET_KEY)
        with (
            shared_cache(stage, args.memcached),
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
                shared_test_cache=True,
            ) as proxy,
        ):
            check = exercise_legacy if args.legacy else exercise
            check(
                proxy,
                owner,
                Events(channel, owner),
                ActivityObserver(channel, broker.shards),
                QuotaCounter(redis, quota, user.id),
                {
                    "ZULIP_RUST_USER_TOPIC_WRITES": "1",
                    "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(secret),
                    "ZULIP_RUST_DJANGO_AUTH_BACKENDS": json.dumps(settings.AUTHENTICATION_BACKENDS),
                    "ZULIP_RUST_SESSION_COOKIE_NAME": settings.SESSION_COOKIE_NAME,
                    "ZULIP_RUST_CSRF_COOKIE_NAME": settings.CSRF_COOKIE_NAME,
                    "ZULIP_RUST_WEB_POST_SCHEME": "https",
                    "ZULIP_RUST_CLIENT_IP_SOURCE": "proxy",
                    **rust_activity_environment(broker),
                    **rust_quota_environment(quota),
                },
            )


if __name__ == "__main__":
    main()

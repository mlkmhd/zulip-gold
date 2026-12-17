# ruff: noqa: INP001
"""Register authenticated clients with a disposable loopback Tornado worker."""

from __future__ import annotations

import json
import socket
import sys
from collections.abc import Iterator
from contextlib import contextmanager
from datetime import timedelta
from pathlib import Path
from secrets import token_hex
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

import requests
from check_draft_workflow import Actor, Events
from django.utils.timezone import now
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, process, reserve_port, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_EVENT_REGISTER_CONFIG"
MAP = "event-register-map.conf"
ROUTES = "event-register-routes.conf"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}


@contextmanager
def tornado_worker(stage: Path) -> Iterator[tuple[int, str, dict[str, str]]]:
    from version import API_FEATURE_LEVEL, ZULIP_MERGE_BASE, ZULIP_VERSION

    port = reserve_port()
    secret = token_hex(32)
    config = stage / "event-register-config.json"
    config.touch(mode=0o600)
    config.write_text(
        json.dumps(
            {
                "shared_secret": secret,
                "default_port": port,
                "zulip_version": ZULIP_VERSION,
                "zulip_feature_level": API_FEATURE_LEVEL,
                "zulip_merge_base": ZULIP_MERGE_BASE,
            }
        )
    )
    script = stage / "private-event-worker.py"
    script.write_text("""
import json
import sys
from pathlib import Path

import django
from django.conf import settings

path = Path(sys.argv[1])
config = json.loads(path.read_text())
assert settings.TEST_SUITE and not settings.PRODUCTION and not settings.USING_RABBITMQ
settings.USING_TORNADO = True
settings.TORNADO_PORTS = [config["default_port"]]
settings.SHARED_SECRET = config["shared_secret"]
settings.JSON_PERSISTENT_QUEUE_FILENAME_PATTERN = str(path.parent / "test-event-queues%s.json")
settings.RATE_LIMITING = False

django.setup()
from django.core.management import call_command
call_command("runtornado", "127.0.0.1:" + str(config["default_port"]), skip_checks=True)
""")
    log = stage / "tornado-register.log"
    with process([sys.executable, str(script), str(config)], log) as child:

        def alive() -> bool:
            assert child.poll() is None, log.read_text()[-5000:]
            with socket.create_connection(("127.0.0.1", port), timeout=1):
                return True

        wait_until(alive, timeout=30)
        yield port, secret, {CONFIG: str(config)}


def exercise(
    tornado: tuple[int, str, dict[str, str]],
    proxy: PrivateReadProxy,
    actor: Actor,
    peer: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from version import API_FEATURE_LEVEL, ZULIP_MERGE_BASE, ZULIP_VERSION
    from zerver.lib.alert_words import user_alert_words
    from zerver.lib.recipient_users import get_recipient_from_user_profiles
    from zerver.lib.scheduled_messages import (
        get_undelivered_reminders,
        get_undelivered_scheduled_messages,
    )
    from zerver.lib.users import max_message_id_for_user
    from zerver.models import Message, ScheduledMessage
    from zerver.models.clients import get_client

    port, secret, _ = tornado
    client = get_client("website")
    charges = dict.fromkeys(counters, 0)
    snapshots: list[object] = []
    queue_ids: set[str] = set()
    base = {
        "sender": actor.user,
        "recipient": get_recipient_from_user_profiles([actor.user], None, actor.user),
        "subject": Message.DM_TOPIC,
        "content": "Native registration fixture",
        "rendered_content": "<p>Native registration fixture</p>",
        "sending_client": client,
        "realm": actor.user.realm,
        "read_by_sender": True,
    }
    message = ScheduledMessage.objects.create(**base, scheduled_timestamp=now() + timedelta(days=1))
    reminder = ScheduledMessage.objects.create(
        **base,
        scheduled_timestamp=now() + timedelta(days=2),
        delivery_type=ScheduledMessage.REMIND,
        reminder_target_message_id=max_message_id_for_user(actor.user),
        reminder_note="Fixture note",
    )

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request(
                "POST", actor.host, {**FORM, "Authorization": "Basic invalid"}, "/api/v1/register"
            )[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        selected: list[str],
        *,
        subscriber: Actor = actor,
        web: bool = False,
        timeout: int | str = 125,
        fetch: list[str] | None = None,
        fallback: bool = False,
    ) -> float:
        api = "/json" if web else "/api/v1"
        path = f"{api}/register?client=website&extra=1"
        fields = {
            "event_types": json.dumps(selected),
            "idle_queue_timeout": json.dumps(timeout),
            "apply_markdown": "true",
            "client_gravatar": "false",
            "narrow": "[]",
            "client_capabilities": '{"notification_settings_null":false,"empty_topic_name":true,"individual_emoji_changes":true}',
        }
        if fetch is not None:
            fields["fetch_event_types"] = json.dumps(fetch)
        counter = counters[subscriber.id]
        before = counter.sample()
        since = int(time())
        clock = perf_counter()
        response, address = proxy.observe(
            "POST",
            subscriber.host,
            {**(subscriber.web if web else subscriber.basic), **FORM},
            path,
            body=urlencode(fields),
        )
        elapsed = (perf_counter() - clock) * 1000
        assert (response[0], address) == (200, upstream), (response, address)
        counter.record_allowed(before, response, path)
        charges[subscriber.id] += 1
        activity.expect(
            user_id=subscriber.id,
            client_id=client.id,
            query="events_register_backend",
            since=since,
            label=path,
        )
        body = json.loads(response[1])
        queue_id = body.pop("queue_id")
        assert queue_id not in queue_ids
        queue_ids.add(queue_id)
        assert body["last_event_id"] == -1
        queue = requests.post(
            f"http://127.0.0.1:{port}/api/v1/events/internal",
            data={
                "queue_id": queue_id,
                "last_event_id": -1,
                "dont_block": "true",
                "client": "internal",
                "user_profile_id": subscriber.id,
                "secret": secret,
            },
            timeout=3,
        ).json()
        assert queue["events"] == [] and queue["result"] == "success", queue
        if fallback:
            assert "raw_users" not in body and "realm_name" in body
        else:
            result = {
                "result": "success",
                "msg": "",
                "last_event_id": -1,
                "zulip_version": ZULIP_VERSION,
                "zulip_feature_level": API_FEATURE_LEVEL,
                "zulip_merge_base": ZULIP_MERGE_BASE,
                "ignored_parameters_unsupported": ["extra"],
            }
            requested = selected if fetch is None else fetch
            if "message" in requested:
                result["max_message_id"] = max_message_id_for_user(subscriber.user)
            if "alert_words" in requested:
                result["alert_words"] = user_alert_words(subscriber.user)
            if "scheduled_messages" in requested:
                result["scheduled_messages"] = get_undelivered_scheduled_messages(subscriber.user)
            if "reminders" in requested:
                result["reminders"] = get_undelivered_reminders(subscriber.user)
            assert body.pop("idle_queue_timeout_secs") > 0
            assert body == result, (body, result)
            snapshots.append(
                (
                    body,
                    {
                        name: response[2][name]
                        for name in ("Content-Type", "Content-Language", "Vary", "Cache-Control")
                    },
                )
            )
        events.assert_empty()
        return elapsed

    def invalid_capabilities(upstream: str) -> None:
        path = "/api/v1/register?client=website"
        counter = counters[actor.id]
        before = counter.sample()
        since = int(time())
        response, peer_address = proxy.observe(
            "POST",
            actor.host,
            {**actor.basic, **FORM},
            path,
            body=urlencode({"event_types": '["message"]', "client_capabilities": "{}"}),
        )
        assert (response[0], peer_address) == (400, upstream), (response, peer_address)
        counter.record_allowed(before, response, path, status=400)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="events_register_backend",
            since=since,
            label=path,
        )
        assert "notification_settings_null" in json.loads(response[1])["msg"]
        events.assert_empty()

    def replay(upstream: str, fallback: str) -> float:
        invalid_capabilities(fallback)
        request(fallback, ["realm"], fallback=True)
        return median(
            [
                request(upstream, ["message", "alert_words"]),
                request(upstream, ["scheduled_messages", "reminders"], web=True, timeout="mobile"),
                request(upstream, ["message", "realm", "presence"], fetch=[], subscriber=peer),
                request(
                    upstream, ["message", "presence"], fetch=["message", "alert_words"], web=True
                ),
            ]
        )

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, snapshots = snapshots, []
        with rust_http_service(environment) as service_port:
            upstream = f"127.0.0.1:{service_port}"
            proxy.enable_routes((ROUTES,), service_port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert reference == snapshots
        proxy.disable_route(ROUTES)
        ready()
        request(proxy.django_address, ["message"], web=True)
        for uid, counter in counters.items():
            counter.verify_total(charges[uid])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} event registration TLS requests, {activity.count} charges and activities, {len(queue_ids)} owned Tornado queues"
        )
        print(f"Median event register: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        message.delete()
        reminder.delete()

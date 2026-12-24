# ruff: noqa: INP001
"""Rehearse reminder creation, delegation and rollback over private TLS."""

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
from django.utils.timezone import now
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
API = "/api/v1/reminders?client=website"
WEB = "/json/reminders?client=website"
MAP = "reminders-write-map.conf"
ROUTES = "reminders-routes.conf"


def exercise(
    proxy: PrivateReadProxy,
    owner: Actor,
    events: Events,
    activity: ActivityObserver,
    counter: QuotaCounter,
    environment: dict[str, str],
) -> None:
    from zerver.models import Message, ScheduledMessage, Stream, UserMessage, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.recipients import get_or_create_direct_message_group

    participant = owner.user
    client = get_client("website")
    group = get_or_create_direct_message_group([owner.id])
    othello = UserProfile.objects.get(realm=participant.realm, delivery_email="othello@zulip.com")
    cordelia = UserProfile.objects.get(realm=participant.realm, delivery_email="cordelia@zulip.com")
    iago = UserProfile.objects.get(realm=participant.realm, delivery_email="iago@zulip.com")
    pair = get_or_create_direct_message_group([owner.id, othello.id])
    conversation = get_or_create_direct_message_group([owner.id, othello.id, cordelia.id, iago.id])
    stream = Stream.objects.get(realm=participant.realm, name="Rome")
    private = Stream.objects.get(realm=participant.realm, name="core team")
    group_recipient = group.recipient_id
    pair_recipient = pair.recipient_id
    conversation_recipient = conversation.recipient_id
    stream_recipient = stream.recipient_id
    private_recipient = private.recipient_id
    assert group_recipient is not None
    assert pair_recipient is not None
    assert conversation_recipient is not None
    assert stream_recipient is not None
    assert private_recipient is not None
    shared_history = private.history_public_to_subscribers
    timestamp = int(time()) + 86400
    messages = Message.objects.bulk_create(
        [
            Message(
                sender=sender,
                realm=participant.realm,
                recipient_id=recipient,
                subject=subject,
                content=content,
                rendered_content="<p>Synthetic message</p>",
                sending_client=client,
                date_sent=now(),
                is_channel_message=subject != Message.DM_TOPIC,
            )
            for content, sender, recipient, subject in (
                ("A synthetic note سلام.", participant, group_recipient, Message.DM_TOPIC),
                ("First line\n\n```\ncode\n```", participant, group_recipient, Message.DM_TOPIC),
                ("/poll Synthetic question", participant, group_recipient, Message.DM_TOPIC),
                ("Without a receipt", participant, group_recipient, Message.DM_TOPIC),
                ("Synthetic channel message", participant, stream_recipient, "Reminder pilot"),
                ("A synthetic incoming DM", othello, pair_recipient, Message.DM_TOPIC),
                (
                    "/todo Synthetic group list",
                    cordelia,
                    conversation_recipient,
                    Message.DM_TOPIC,
                ),
                ("Synthetic group text", participant, conversation_recipient, Message.DM_TOPIC),
                ("A message on a protected topic", participant, private_recipient, "A [topic]"),
                (
                    "A protected message without a receipt",
                    participant,
                    private_recipient,
                    "Hidden",
                ),
                ("/poll Synthetic channel poll", othello, stream_recipient, ""),
            )
        ]
    )
    targets = [message.id for message in messages]
    jobs = ScheduledMessage.objects.filter(
        sender=participant,
        delivery_type=ScheduledMessage.REMIND,
        reminder_target_message_id__in=targets,
    )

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
            client_id=client.id,
            query="create_reminders_message_backend",
            since=since,
            label=path,
        )
        return json.loads(response[1]), elapsed

    def create(path: str, target: int, note: str, upstream: str) -> tuple[dict[str, object], float]:
        reply, elapsed = request(
            path,
            {
                "message_id": target,
                "note": note,
                "scheduled_delivery_timestamp": timestamp,
                "extra": 1,
            },
            upstream,
        )
        reminder_id = reply["reminder_id"]
        assert isinstance(reminder_id, int)
        assert reply == {
            "result": "success",
            "msg": "",
            "reminder_id": reminder_id,
            "ignored_parameters_unsupported": ["extra"],
        }
        job = jobs.get(id=reminder_id)
        assert (
            job.delivery_type,
            job.recipient_id,
            job.reminder_note,
            job.read_by_sender,
            job.failed,
            job.delivered,
            job.has_attachment,
            job.sending_client_id,
            job.topic_name(),
        ) == (
            ScheduledMessage.REMIND,
            group.recipient_id,
            note,
            False,
            False,
            False,
            False,
            client.id,
            Message.DM_TOPIC,
        )
        event = job.to_reminder_dict()
        assert event["reminder_target_message_id"] == target
        assert event["scheduled_delivery_timestamp"] == timestamp
        assert events.next() == {
            "event": {"type": "reminders", "op": "add", "reminders": [event]},
            "users": [owner.id],
        }
        events.count += 1
        events.assert_empty()
        job.delete()
        return {key: value for key, value in event.items() if key != "reminder_id"}, elapsed

    def replay(upstream: str, fallback: str) -> tuple[list[dict[str, object]], float]:
        replies = [
            create(API, targets[0], "", upstream)[0],
            create(WEB, targets[0], "\n**Synthetic یادداشت**  ", upstream)[0],
            create(API, targets[2], "Poll", upstream)[0],
            create(API, targets[1], "Nested fence", fallback)[0],
            create(WEB, targets[4], "Channel", upstream)[0],
            create(WEB, targets[5], "One-on-one", upstream)[0],
            create(API, targets[6], "", upstream)[0],
            create(WEB, targets[7], "", upstream)[0],
            create(API, targets[8], "", upstream)[0],
            create(WEB, targets[10], "Empty topic", upstream)[0],
        ]
        replies.extend(
            request(
                path,
                {"message_id": target, "note": note, "scheduled_delivery_timestamp": delivery},
                expected_upstream,
                400,
            )[0]
            for path, target, note, delivery, expected_upstream in (
                (API, targets[3], "", timestamp, fallback),
                (WEB, targets[9], "", timestamp, fallback),
                (
                    WEB,
                    targets[0],
                    "س" * (settings.MAX_REMINDER_NOTE_LENGTH + 1),
                    timestamp,
                    fallback,
                ),
                (WEB, targets[0], "", 100, upstream),
            )
        )
        samples = [create(API, targets[0], "Benchmark", upstream)[1] for _ in range(6)]
        assert not jobs.exists()
        events.assert_empty()
        return replies, median(samples[2:])

    try:
        private.history_public_to_subscribers = False
        private.save(update_fields=["history_public_to_subscribers"])
        UserMessage.objects.bulk_create(
            [
                UserMessage(user_profile=participant, message=message)
                for message in messages[:3] + messages[5:9]
            ]
        )
        wait_until(lambda: proxy.request("POST", owner.host, {}, API)[0] == 401, timeout=30)
        expected, django_ms = replay(proxy.django_address, proxy.django_address)
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)

            def unauthenticated_post() -> bool:
                reply, backend = proxy.observe(
                    "POST",
                    owner.host,
                    {"Content-Type": "application/x-www-form-urlencoded"},
                    API,
                    body=urlencode(
                        {"message_id": targets[0], "scheduled_delivery_timestamp": timestamp}
                    ),
                )
                return (reply[0], backend) == (401, upstream)

            wait_until(unauthenticated_post, timeout=30)
            actual, rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            for candidate, reference in zip(actual, expected, strict=True):
                assert candidate == reference, (candidate, reference)

        assert proxy.request("POST", owner.host, owner.basic, API)[0] == 502
        proxy.disable_route(ROUTES)
        stable = 0

        def restored() -> bool:
            nonlocal stable
            if all(
                proxy.request("POST", owner.host, {}, path)[0] in {401, 403} for path in (API, WEB)
            ):
                stable += 1
            else:
                stable = 0
            return stable >= 3

        wait_until(restored, timeout=30)
        assert (
            create(WEB, targets[0], "\n**Synthetic یادداشت**  ", proxy.django_address)[0]
            == expected[1]
        )
        activity.assert_empty()
        counter.verify_total(41)
        assert events.count == 33
        print(
            f"{proxy.requests} reminder TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered owner events"
        )
        print(
            f"Median reminder POST over four warmed samples: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms"
        )
    finally:
        private.history_public_to_subscribers = shared_history
        private.save(update_fields=["history_public_to_subscribers"])
        jobs.delete()
        Message.objects.filter(id__in=targets).delete()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", type=Path, required=True)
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
        tempfile.TemporaryDirectory(prefix="reminder-", dir=root) as temporary,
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
            exercise(
                proxy,
                owner,
                Events(channel, owner),
                ActivityObserver(channel, broker.shards),
                QuotaCounter(redis, quota, user.id),
                {
                    "ZULIP_RUST_SCHEDULED_DIRECT_WRITES": "1",
                    "ZULIP_RUST_REMINDER_NOTE_LIMIT": str(settings.MAX_REMINDER_NOTE_LENGTH),
                    "ZULIP_RUST_MAX_MESSAGE_LENGTH": str(settings.MAX_MESSAGE_LENGTH),
                    "ZULIP_RUST_SCHEDULED_REALM_URLS": json.dumps({user.realm_id: user.realm.url}),
                    "ZULIP_RUST_SCHEDULED_INLINE_IMAGE_PREVIEW": str(
                        int(settings.INLINE_IMAGE_PREVIEW)
                    ),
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

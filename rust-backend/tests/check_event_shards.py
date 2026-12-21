# ruff: noqa: INP001
"""Replay the Rust HTTP listener against two private Tornado shards and RabbitMQ."""

import argparse
import asyncio
import base64
import json
import os
import sys
import tempfile
from contextlib import ExitStack
from pathlib import Path
from secrets import token_hex
from socket import AF_INET
from statistics import median
from time import perf_counter
from typing import TYPE_CHECKING
from unittest.mock import patch
from urllib.parse import unquote, urlencode, urlsplit

import django
import orjson
import pika
from check_scheduled_message_workflow import shared_cache
from check_user_activity_worker import worker_process
from django.conf import settings
from read_proxy_fixture import validate_fixture, validate_local_root, verify_private_database
from tornado.httpclient import AsyncHTTPClient, HTTPRequest, HTTPResponse
from tornado.netutil import bind_sockets

if TYPE_CHECKING:
    from zerver.models import UserProfile


def prepare_message_fanout(owner: "UserProfile") -> tuple[bytes, str, int]:
    from zerver.actions.message_send import check_message, do_send_messages
    from zerver.lib.addressee import Addressee
    from zerver.models import UserProfile
    from zerver.models.clients import get_client
    from zerver.tornado.django_api import _event_to_dict

    sender = UserProfile.objects.get(realm=owner.realm, delivery_email="iago@zulip.com")
    outsider = UserProfile.objects.get(realm=owner.realm, delivery_email="othello@zulip.com")
    message = check_message(
        sender,
        get_client("website"),
        Addressee.for_user_profile(owner),
        "مرحلهٔ مهاجرت رویداد",
        no_previews=True,
        disable_external_notifications=True,
    )
    with patch("zerver.actions.message_send.send_event_on_commit") as send:
        [result] = do_send_messages([message])
    send.assert_called_once()
    _, event, users = send.call_args.args
    assert {user["id"] for user in users} == {owner.id, sender.id}
    authorization = (
        "Basic "
        + base64.b64encode(f"{outsider.delivery_email}:{outsider.api_key}".encode()).decode()
    )
    return (
        orjson.dumps({"event": _event_to_dict(event), "users": users}),
        authorization,
        result.message_id,
    )


async def replay(
    gateway: Path,
    memcached: Path,
    root: Path,
    user_id: int,
    host: str,
    authorization: str,
    broker_url: str,
    restore_with_python: bool,
    notice_worker: Path | None,
    storage_worker: Path | None,
    message_fanout: tuple[bytes, str, int] | None,
) -> None:
    reservations = [bind_sockets(0, address="127.0.0.1", family=AF_INET)[0] for _ in range(3)]
    entry_port, owner_port, rust_port = [sock.getsockname()[1] for sock in reservations]
    for sock in reservations:
        sock.close()
    broker = urlsplit(broker_url)
    vhost = unquote(broker.path.removeprefix("/"))
    assert broker.scheme == "amqp" and broker.hostname == "127.0.0.1" and vhost not in ("", "/")

    client = AsyncHTTPClient(force_instance=True)

    def request(
        port: int, method: str = "GET", *, actor_auth: str = authorization, **params: str | int
    ) -> asyncio.Future[HTTPResponse]:
        return client.fetch(
            HTTPRequest(
                f"http://127.0.0.1:{port}/api/v1/events?{urlencode(params)}",
                method=method,
                headers={
                    "Host": host,
                    "Authorization": actor_auth,
                    "User-Agent": "event-shards",
                },
                request_timeout=8,
            ),
            raise_error=False,
        )

    async def await_listener(port: int) -> None:
        async with asyncio.timeout(12):
            while True:
                try:
                    _, writer = await asyncio.open_connection("127.0.0.1", port)
                except ConnectionRefusedError:
                    await asyncio.sleep(0.06)
                else:
                    writer.close()
                    await writer.wait_closed()
                    return

    try:
        with (
            tempfile.TemporaryDirectory(prefix="rust-event-shards-", dir=root) as tmp,
            shared_cache(Path(tmp), memcached),
            pika.BlockingConnection(pika.URLParameters(broker_url)) as rabbit,
            ExitStack() as processes,
        ):
            settings_path = Path(tmp) / "rust_event_shard_settings.py"
            base_settings = os.environ["DJANGO_SETTINGS_MODULE"]
            snapshot_pattern = str(Path(tmp) / "queues%s.json")
            settings_path.write_text(
                "from importlib import import_module\n"
                f"globals().update({{key: value for key, value in vars(import_module({base_settings!r})).items() if key.isupper()}})\n"
                "ROOT_URLCONF = 'zproject.tornado_urls'\n"
                "TEST_SUITE = False\nUSING_RABBITMQ = True\n"
                "SECURE_SSL_REDIRECT = False\nRABBITMQ_USE_TLS = False\n"
                f"ALLOWED_HOSTS = [{host!r}]\n"
                f"TORNADO_PROCESSES = 2\nTORNADO_PORTS = [{owner_port}, {entry_port}]\n"
                "RABBITMQ_HOST = '127.0.0.1'\n"
                f"RABBITMQ_PORT = {broker.port or 5672}\nRABBITMQ_VHOST = {vhost!r}\n"
                f"CACHES = {{**CACHES, 'default': {settings.CACHES['default']!r}}}\n"
                f"DEPLOY_ROOT = {tmp!r}\n"
                f"JSON_PERSISTENT_QUEUE_FILENAME_PATTERN = {snapshot_pattern!r}\n"
            )
            env = {
                **os.environ,
                "DJANGO_SETTINGS_MODULE": settings_path.stem,
                "PYTHONPATH": f"{tmp}:{os.environ['PYTHONPATH']}",
                "ZULIP_RUST_EVENT_PORT": str(rust_port),
                "ZULIP_RUST_EVENT_TRANSPORT_SECRET": token_hex(32),
                "ZULIP_RUST_EVENT_TORNADO_PORTS": f"{entry_port},{owner_port}",
            }
            notice_secret = token_hex(32)
            if notice_worker is not None:
                env["ZULIP_RUST_EVENT_NOTICE_SECRET"] = notice_secret
            storage_args = []
            if storage_worker is not None:
                env["ZULIP_RUST_EVENT_STORAGE"] = "0"
                storage_args = ["--rust-event-storage", str(storage_worker)]
            channel = rabbit.channel()
            owner_process = processes.enter_context(ExitStack())
            owner_ingress = processes.enter_context(ExitStack())
            for port in (entry_port, owner_port):
                queue = channel.queue_declare(f"notify_tornado_port_{port}", durable=True).method
                assert queue.message_count == queue.consumer_count == 0
                stack = owner_process if port == owner_port else processes
                stack.enter_context(
                    worker_process(
                        Path(sys.executable),
                        env,
                        str(root / "manage.py"),
                        "runtornado",
                        "--skip-checks",
                        *storage_args,
                        f"127.0.0.1:{port}",
                    )
                )
            processes.enter_context(worker_process(gateway, env))
            processes.callback(client.close)
            await asyncio.gather(
                await_listener(entry_port), await_listener(owner_port), await_listener(rust_port)
            )
            channel.confirm_delivery()
            target_queue = f"notify_tornado_port_{owner_port}"
            if notice_worker is not None:
                processes.enter_context(
                    worker_process(notice_worker, env, str(entry_port), "--sharded")
                )
                owner_ingress.enter_context(
                    worker_process(notice_worker, env, str(owner_port), "--sharded")
                )
            async with asyncio.timeout(8):
                while any(
                    channel.queue_declare(queue, passive=True).method.consumer_count != 1
                    for queue in (target_queue, f"notify_tornado_port_{entry_port}")
                ):
                    await asyncio.sleep(0.03)
            if notice_worker is not None:
                contender = rabbit.channel()
                try:
                    contender.basic_consume(target_queue, lambda *args: None)
                except pika.exceptions.ChannelClosedByBroker as error:
                    assert error.reply_code in (403, 405)
                    assert "exclusive" in error.reply_text.lower()
                else:
                    contender.close()
                    raise AssertionError("A second consumer was allowed onto the event queue")

            def notify(value: str, event_type: str = "fixture") -> None:
                channel.basic_publish(
                    "",
                    target_queue,
                    json.dumps({"users": [user_id], "event": {"type": event_type, "value": value}}),
                    pika.BasicProperties(delivery_mode=2),
                    mandatory=True,
                )

            async def benchmark() -> float:
                registered = await request(
                    rust_port, dont_block="true", event_types=json.dumps(["benchmark"])
                )
                assert registered.code == 200
                queue_id = json.loads(registered.body)["queue_id"]
                samples = []
                for id in range(20):
                    poll = request(rust_port, queue_id=queue_id, last_event_id=id - 1)
                    start = perf_counter()
                    notify(str(id), event_type="benchmark")
                    response = await poll
                    assert response.code == 200
                    assert json.loads(response.body)["events"] == [
                        {"type": "benchmark", "value": str(id), "id": id}
                    ]
                    samples.append(perf_counter() - start)
                assert (await request(owner_port, "DELETE", queue_id=queue_id)).code == 200
                return median(samples) * 1000

            misrouted = await request(entry_port, dont_block="true")
            assert misrouted.headers["X-Accel-Redirect"] == (
                f"/internal/tornado/{owner_port}/api/v1/events?dont_block=true"
            )
            broadcast_queues = []
            for _ in range(2):
                result = await request(
                    rust_port, dont_block="true", event_types=json.dumps(["broadcast"])
                )
                assert result.code == 200
                broadcast_queues.append(json.loads(result.body)["queue_id"])
            broadcast_polls = [
                request(rust_port, queue_id=queue, last_event_id=-1) for queue in broadcast_queues
            ]
            notify("common payload", event_type="broadcast")
            for response in await asyncio.gather(*broadcast_polls):
                assert response.code == 200
                assert json.loads(response.body)["events"] == [
                    {"type": "broadcast", "value": "common payload", "id": 0}
                ]
            for queue in broadcast_queues:
                assert (await request(owner_port, "DELETE", queue_id=queue)).code == 200

            if message_fanout is not None:
                from zerver.lib.queue import mobile_notifications_queue_name
                from zerver.models.scheduled_jobs import NotificationTriggers

                body, outsider_auth, message_id = message_fanout
                intended = await request(
                    rust_port,
                    dont_block="true",
                    event_types=json.dumps(["message"]),
                    narrow=json.dumps([["is", "dm"]]),
                )
                filtered = await request(
                    rust_port,
                    dont_block="true",
                    event_types=json.dumps(["message"]),
                    narrow=json.dumps([["topic", "hidden"]]),
                )
                outsider = await request(
                    rust_port,
                    actor_auth=outsider_auth,
                    dont_block="true",
                    event_types=json.dumps(["message"]),
                )
                assert intended.code == filtered.code == outsider.code == 200
                intended_queue = json.loads(intended.body)["queue_id"]
                filtered_queue = json.loads(filtered.body)["queue_id"]
                outsider_queue = json.loads(outsider.body)["queue_id"]
                push_queue = mobile_notifications_queue_name(user_id)
                mail_queue = "missedmessage_emails"
                for notification_queue in (push_queue, mail_queue):
                    info = channel.queue_declare(notification_queue, durable=True).method
                    assert info.consumer_count == info.message_count == 0
                # Exercise the offline decision on the private broker with
                # no email or mobile delivery consumers.
                notice = orjson.loads(body)
                notice["event"].update(
                    disable_external_notifications=False,
                    presence_idle_user_ids=[user_id],
                    push_device_registered_user_ids=[user_id],
                    dm_mention_push_disabled_user_ids=[],
                    dm_mention_email_disabled_user_ids=[],
                )
                channel.basic_publish(
                    "",
                    target_queue,
                    orjson.dumps(notice),
                    pika.BasicProperties(delivery_mode=2),
                    mandatory=True,
                )
                delivered = await request(rust_port, queue_id=intended_queue, last_event_id=-1)
                assert delivered.code == 200
                [event] = json.loads(delivered.body)["events"]
                assert event["type"] == "message" and event["message"]["id"] == message_id
                assert event["id"] == 0
                assert "internal_data" not in event
                for notification_queue in (push_queue, mail_queue):
                    delivery, _, notification_body = channel.basic_get(notification_queue)
                    assert delivery is not None and notification_body is not None
                    assert delivery.delivery_tag is not None
                    notification = orjson.loads(notification_body)
                    assert notification["user_profile_id"] == user_id
                    assert notification["message_id"] == message_id
                    assert notification["trigger"] == NotificationTriggers.DIRECT_MESSAGE
                    assert notification["mentioned_user_group_id"] is None
                    if notification_queue == push_queue:
                        assert notification["type"] == "add"
                    channel.basic_ack(delivery.delivery_tag)
                    assert (
                        channel.queue_declare(notification_queue, passive=True).method.message_count
                        == 0
                    )
                removed_by_narrow = await request(
                    rust_port, queue_id=filtered_queue, last_event_id=-1, dont_block="true"
                )
                assert removed_by_narrow.code == 200
                assert json.loads(removed_by_narrow.body)["events"] == []
                unseen = await request(
                    rust_port,
                    actor_auth=outsider_auth,
                    queue_id=outsider_queue,
                    last_event_id=-1,
                    dont_block="true",
                )
                assert unseen.code == 200 and json.loads(unseen.body)["events"] == []
                assert (await request(owner_port, "DELETE", queue_id=intended_queue)).code == 200
                assert (await request(owner_port, "DELETE", queue_id=filtered_queue)).code == 200
                assert (
                    await request(
                        owner_port, "DELETE", actor_auth=outsider_auth, queue_id=outsider_queue
                    )
                ).code == 200
                print("Published direct message respected recipient access and both queue narrows.")
            registered = await request(
                rust_port, dont_block="true", event_types=json.dumps(["fixture", "restart"])
            )
            assert registered.code == 200 and "X-Accel-Redirect" not in registered.headers
            queue_id = json.loads(registered.body)["queue_id"]
            initial = request(rust_port, queue_id=queue_id, last_event_id=-1)
            await asyncio.sleep(0.3)
            assert not initial.done()
            if notice_worker is not None:
                private_url = f"http://127.0.0.1:{owner_port}/internal/rust_event_notice"
                for secret, notice_queue in (
                    (token_hex(32), target_queue),
                    (notice_secret, f"notify_tornado_port_{entry_port}"),
                ):
                    injected = await client.fetch(
                        HTTPRequest(
                            private_url,
                            method="POST",
                            headers={
                                "X-Zulip-Event-Notice-Secret": secret,
                                "X-Zulip-Event-Notice-Queue": notice_queue,
                            },
                            body=json.dumps({"event": {"type": "fixture"}, "users": [user_id]}),
                        ),
                        raise_error=False,
                    )
                    assert injected.code == 404 and not initial.done()

                malformed = {"event": {"type": "realm_user"}, "users": [user_id]}
                failed_notice = await client.fetch(
                    HTTPRequest(
                        private_url,
                        method="POST",
                        headers={
                            "X-Zulip-Event-Notice-Secret": notice_secret,
                            "X-Zulip-Event-Notice-Queue": target_queue,
                        },
                        body=json.dumps(malformed),
                    ),
                    raise_error=False,
                )
                assert failed_notice.code == 200
                assert json.loads(failed_notice.body) == {**malformed, "failed_tries": 1}
                channel.basic_publish(
                    "", target_queue, failed_notice.body, pika.BasicProperties(delivery_mode=2)
                )
            notify("before rollback")
            received = await initial
            assert received.code == 200 and json.loads(received.body)["queue_id"] == queue_id
            assert json.loads(received.body)["events"] == [
                {"type": "fixture", "value": "before rollback", "id": 0}
            ]
            rust_notice_ms = await benchmark() if notice_worker is not None else None

            ongoing = request(rust_port, queue_id=queue_id, last_event_id=0)
            await asyncio.sleep(0.3)
            assert not ongoing.done()
            direct = request(owner_port, queue_id=queue_id, last_event_id=0)
            replaced = await ongoing
            assert replaced.code == 200 and json.loads(replaced.body)["events"] == []
            notify("after rollback")
            direct_response = await direct
            assert direct_response.code == 200 and json.loads(direct_response.body)["events"] == [
                {"type": "fixture", "value": "after rollback", "id": 1}
            ]

            empty = await request(rust_port, queue_id=queue_id, last_event_id=1, dont_block="true")
            assert empty.code == 200 and json.loads(empty.body)["events"] == []
            observer = await request(
                owner_port, dont_block="true", event_types=json.dumps(["snapshot_barrier"])
            )
            assert observer.code == 200
            observer_id = json.loads(observer.body)["queue_id"]
            barrier = request(owner_port, queue_id=observer_id, last_event_id=-1)
            notify("retained across restart")
            notify("persist now", event_type="snapshot_barrier")
            assert json.loads((await barrier).body)["events"] == [
                {"type": "snapshot_barrier", "value": "persist now", "id": 0}
            ]
            assert (await request(owner_port, "DELETE", queue_id=observer_id)).code == 200

            owner_ingress.close()
            owner_process.close()
            restart_env = env
            if restore_with_python:
                restart_env = {
                    **env,
                    "ZULIP_RUST_EVENT_STORAGE": "0",
                    "ZULIP_RUST_EVENT_FANOUT": "0",
                }
            if notice_worker is not None:
                restart_env = dict(restart_env)
                del restart_env["ZULIP_RUST_EVENT_NOTICE_SECRET"]
                notify("published while the owner was offline")
                unavailable = await asyncio.create_subprocess_exec(
                    notice_worker, str(owner_port), "--sharded", env=env
                )
                assert await asyncio.wait_for(unavailable.wait(), timeout=12) == 1
                delivery, _, offline_body = channel.basic_get(target_queue)
                assert delivery is not None and delivery.redelivered
                assert delivery.delivery_tag is not None and offline_body is not None
                assert (
                    json.loads(offline_body)["event"]["value"]
                    == "published while the owner was offline"
                )
                channel.basic_nack(delivery.delivery_tag, requeue=True)
            owner_process.enter_context(
                worker_process(
                    Path(sys.executable),
                    restart_env,
                    str(root / "manage.py"),
                    "runtornado",
                    "--skip-checks",
                    *([] if restore_with_python else storage_args),
                    f"127.0.0.1:{owner_port}",
                )
            )
            await await_listener(owner_port)
            async with asyncio.timeout(8):
                while True:
                    restored = await request(
                        rust_port, queue_id=queue_id, last_event_id=1, dont_block="true"
                    )
                    if restored.code == 200:
                        break
                    assert restored.code == 400
                    await asyncio.sleep(0.05)
            retained, restart, *recovered = json.loads(restored.body)["events"]
            assert retained == {"type": "fixture", "value": "retained across restart", "id": 2}
            assert restart["type"] == "restart" and restart["id"] == 3

            last_event_id = 3
            if rust_notice_ms is not None:
                if not recovered:
                    response = await request(rust_port, queue_id=queue_id, last_event_id=3)
                    recovered = json.loads(response.body)["events"]
                assert recovered == [
                    {"type": "fixture", "value": "published while the owner was offline", "id": 4}
                ]
                last_event_id = 4
                python_notice_ms = await benchmark()
                print(
                    f"Median notification to poll: Tornado consumer {python_notice_ms:.2f} ms, "
                    f"Rust consumer {rust_notice_ms:.2f} ms."
                )
            pending = request(rust_port, queue_id=queue_id, last_event_id=last_event_id)
            await asyncio.sleep(0.3)
            assert not pending.done()
            deleted = await request(rust_port, "DELETE", queue_id=queue_id)
            assert deleted.code == 200
            ended = await pending
            assert ended.code == 200 and json.loads(ended.body)["events"] == []
            missing = await request(
                rust_port, queue_id=queue_id, last_event_id=last_event_id, dont_block="true"
            )
            assert missing.code == 400 and json.loads(missing.body)["code"] == "BAD_EVENT_QUEUE_ID"
    finally:
        client.close()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", required=True, type=Path)
    parser.add_argument("--gateway", required=True, type=Path)
    parser.add_argument("--memcached", required=True, type=Path)
    parser.add_argument("--restore-with-python", action="store_true")
    parser.add_argument("--notice-worker", type=Path)
    parser.add_argument("--storage-worker", type=Path)
    parser.add_argument("--exercise-message-fanout", action="store_true")
    args = parser.parse_args()
    root = args.fixture_root.resolve(strict=True)
    gateway = args.gateway.resolve(strict=True)
    memcached = args.memcached.resolve(strict=True)
    validate_local_root(root)
    validate_fixture(root)
    django.setup()
    verify_private_database()

    from zerver.models import UserProfile

    owner = UserProfile.objects.get(realm__string_id="zulip", delivery_email="hamlet@zulip.com")
    authorization = (
        "Basic " + base64.b64encode(f"{owner.delivery_email}:{owner.api_key}".encode()).decode()
    )
    asyncio.run(
        replay(
            gateway,
            memcached,
            root,
            owner.id,
            urlsplit(owner.realm.url).netloc,
            authorization,
            os.environ["ZULIP_RUST_AMQP_URL"],
            args.restore_with_python,
            args.notice_worker.resolve(strict=True) if args.notice_worker is not None else None,
            args.storage_worker.resolve(strict=True) if args.storage_worker is not None else None,
            prepare_message_fanout(owner) if args.exercise_message_fanout else None,
        )
    )
    print(
        "Both Tornado shards, RabbitMQ notifications, restart, cleanup, and direct rollback matched."
    )


if __name__ == "__main__":
    main()

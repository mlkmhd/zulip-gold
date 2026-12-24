# ruff: noqa: INP001
"""Replay the webhook worker with a private RabbitMQ vhost and loopback proxy."""

import argparse
import os
import subprocess
import sys
import tempfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from secrets import token_hex
from threading import Thread
from typing import Any
from unittest.mock import patch
from urllib.parse import unquote, urlsplit

import django
import orjson
import pika
from check_user_activity_worker import worker_process
from django.db.models import QuerySet
from read_proxy_fixture import (
    validate_fixture,
    validate_local_root,
    verify_private_database,
    wait_until,
)
from typing_extensions import override


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", required=True, type=Path)
    parser.add_argument("--rust-worker", type=Path)
    args = parser.parse_args()
    root = args.fixture_root.resolve(strict=True)
    rust_worker = args.rust_worker.resolve(strict=True) if args.rust_worker is not None else None
    validate_local_root(root)
    validate_fixture(root)
    django.setup()
    verify_private_database()

    from zerver.actions.create_user import do_create_user
    from zerver.actions.message_send import check_message, do_send_messages
    from zerver.lib.addressee import Addressee
    from zerver.lib.partial import partial
    from zerver.lib.queue import queue_event_on_commit
    from zerver.lib.users import add_service
    from zerver.models import Message, Service, UserMessage, UserProfile
    from zerver.models.clients import get_client

    broker_url = os.environ["ZULIP_RUST_AMQP_URL"]
    address = urlsplit(broker_url)
    vhost = unquote(address.path.removeprefix("/"))
    assert address.scheme == "amqp" and address.hostname == "127.0.0.1" and vhost not in ("", "/")
    queue_name = "outgoing_webhooks"
    origin = "http://bot-webhook.invalid/worker"
    sender = UserProfile.objects.get(realm__string_id="zulip", delivery_email="hamlet@zulip.com")
    bot = do_create_user(
        email=f"webhook-transport-{token_hex(6)}@zulip.com",
        password=None,
        realm=sender.realm,
        full_name="Webhook transport fixture",
        bot_type=UserProfile.OUTGOING_WEBHOOK_BOT,
        bot_owner=sender,
        acting_user=None,
    )
    add_service(
        "fixture",
        user_profile=bot,
        base_url=origin,
        interface=Service.GENERIC,
        token="fixture-token",
    )
    seen: list[dict[str, Any]] = []

    class FixtureProxy(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            assert self.path == origin and self.headers["X-Smokescreen-Role"] == "webhook"
            payload = orjson.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert payload["token"] == "fixture-token"
            message_id = payload["message"]["id"]
            already_attempted = any(previous["message"]["id"] == message_id for previous in seen)
            seen.append(payload)
            if not already_attempted:
                # The queue worker must publish one retry before preparing a response.
                self.close_connection = True
                return

            body = orjson.dumps({"content": f"Webhook reply {message_id}"})
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        @override
        def log_message(self, format: str, *args: Any) -> None:
            pass

    def send_fixture() -> tuple[int, dict[str, Any]]:
        deliveries: list[dict[str, Any]] = []

        def capture(queue: str, event: dict[str, Any]) -> None:
            if queue == queue_name:
                deliveries.append(event)
            else:
                queue_event_on_commit(queue, event)

        with patch("zerver.actions.message_send.queue_event_on_commit", side_effect=capture):
            prepared = check_message(
                sender,
                get_client("website"),
                Addressee.for_user_profile(bot),
                "نمونهٔ محلی وب‌هوک",
                disable_external_notifications=True,
                no_previews=True,
            )
            [result] = do_send_messages([prepared])
        [notice] = deliveries
        assert notice["message"]["id"] == result.message_id
        return result.message_id, notice

    def complete(
        receipt: UserMessage,
        replies: QuerySet[Message],
        acknowledgments: Path,
        expected: int | None,
    ) -> bool:
        receipt.refresh_from_db()
        return (
            receipt.flags.read
            and replies.exists()
            and (
                expected is None
                or (
                    acknowledgments.exists()
                    and len(acknowledgments.read_text().splitlines()) == expected
                )
            )
        )

    with (
        tempfile.TemporaryDirectory(prefix="webhook-transport-", dir=root) as tmp,
        pika.BlockingConnection(pika.URLParameters(broker_url)) as broker,
        ThreadingHTTPServer(("127.0.0.1", 0), FixtureProxy) as proxy,
    ):
        channel = broker.channel()
        queue = channel.queue_declare(queue_name, durable=True).method
        assert queue.message_count == queue.consumer_count == 0
        channel.confirm_delivery()
        trace = Path(tmp) / "native-post-count"
        acknowledgments = Path(tmp) / "acknowledgments"
        python_retries = Path(tmp) / "python-retries"
        worker_settings = Path(tmp) / "webhook_transport_settings.py"
        base_settings = os.environ["DJANGO_SETTINGS_MODULE"]
        worker_settings.write_text(
            "from importlib import import_module\n"
            "from pathlib import Path\n"
            "from pika.adapters.blocking_connection import BlockingChannel\n"
            "from zproject.config import config_file\n"
            f"globals().update({{key: value for key, value in vars(import_module({base_settings!r})).items() if key.isupper()}})\n"
            "USING_RABBITMQ = True\nDEVELOPMENT = False\nSTAGING = False\n"
            "RABBITMQ_HOST = '127.0.0.1'\nRABBITMQ_USE_TLS = False\n"
            f"RABBITMQ_PORT = {address.port or 5672}\nRABBITMQ_VHOST = {vhost!r}\n"
            "if not config_file.has_section('http_proxy'):\n"
            "    config_file.add_section('http_proxy')\n"
            "config_file.set('http_proxy', 'host', '127.0.0.1')\n"
            f"config_file.set('http_proxy', 'port', {str(proxy.server_port)!r})\n"
            "from zerver.lib import native_outbound_http\n"
            "native_post = native_outbound_http._post_webhook\n"
            "if native_post is not None:\n"
            "    def traced_post(*args):\n"
            f"        with Path({str(trace)!r}).open('a') as marker:\n"
            "            marker.write('post\\n')\n"
            "        return native_post(*args)\n"
            "    native_outbound_http._post_webhook = traced_post\n"
            "basic_ack = BlockingChannel.basic_ack\n"
            "def traced_ack(self, *args, **kwargs):\n"
            "    basic_ack(self, *args, **kwargs)\n"
            f"    with Path({str(acknowledgments)!r}).open('a') as marker:\n"
            "        marker.write('ack\\n')\n"
            "BlockingChannel.basic_ack = traced_ack\n"
            "basic_publish = BlockingChannel.basic_publish\n"
            "def traced_publish(self, exchange, routing_key, *args, **kwargs):\n"
            "    if routing_key == 'outgoing_webhooks':\n"
            f"        with Path({str(python_retries)!r}).open('a') as marker:\n"
            "            marker.write('retry\\n')\n"
            "    return basic_publish(self, exchange, routing_key, *args, **kwargs)\n"
            "BlockingChannel.basic_publish = traced_publish\n"
        )
        thread = Thread(target=proxy.serve_forever)
        thread.start()
        try:

            def publish(notice: dict[str, Any]) -> None:
                channel.basic_publish(
                    "",
                    queue_name,
                    orjson.dumps(notice),
                    pika.BasicProperties(delivery_mode=2),
                    mandatory=True,
                )

            def queue_state(messages: int) -> bool:
                state = channel.queue_declare(queue_name, passive=True).method
                return state.message_count == messages and state.consumer_count == 0

            python_attempts = 0
            native_attempts = 0
            modes = ("0", "1", "0") if rust_worker is not None else ("0", "1")
            for native in modes:
                message_id, notice = send_fixture()
                receipt = UserMessage.objects.get(user_profile=bot, message_id=message_id)
                assert not receipt.flags.read
                replies = Message.objects.filter(
                    realm_id=bot.realm_id, sender=bot, content=f"Webhook reply {message_id}"
                )

                env = {
                    **os.environ,
                    "DJANGO_SETTINGS_MODULE": worker_settings.stem,
                    "PYTHONPATH": f"{tmp}:{os.environ['PYTHONPATH']}",
                    "ZULIP_RUST_OUTGOING_WEBHOOK": native,
                    "NO_PROXY": "*",
                    "no_proxy": "*",
                    "REQUESTS_CA_BUNDLE": "",
                    "CURL_CA_BUNDLE": "",
                }
                if native == "1" and rust_worker is not None:
                    publish(notice)
                    broken_processor = (
                        "import sys; out=sys.stdout.buffer; out.write(b'ZWH1'); out.flush(); "
                        "source=sys.stdin.buffer; source.read(int.from_bytes(source.read(4), 'big')); "
                        "sys.exit(1)"
                    )
                    failed = subprocess.run(
                        [rust_worker, "--", sys.executable, "-c", broken_processor],
                        env=env,
                        check=False,
                        timeout=15,
                    )
                    assert failed.returncode == 1
                    wait_until(partial(queue_state, 1))
                    receipt.refresh_from_db()
                    assert not receipt.flags.read and not replies.exists()
                    program = rust_worker
                    command = (
                        "--",
                        sys.executable,
                        str(root / "manage.py"),
                        "process_outgoing_webhook_jobs",
                        "--skip-checks",
                    )
                    expected_acknowledgments = None
                else:
                    python_attempts += 1
                    program = Path(sys.executable)
                    command = (
                        str(root / "manage.py"),
                        "process_queue",
                        "--skip-checks",
                        "--queue_name",
                        queue_name,
                    )
                    expected_acknowledgments = python_attempts * 2
                    publish(notice)
                with worker_process(program, env, *command):
                    wait_until(
                        partial(
                            complete, receipt, replies, acknowledgments, expected_acknowledgments
                        ),
                        timeout=15,
                    )
                wait_until(partial(queue_state, 0))
                assert replies.count() == 1
                attempts = [call for call in seen if call["message"]["id"] == message_id]
                assert len(attempts) == 2 and attempts[0] == attempts[1]
                assert attempts[0]["data"] == "نمونهٔ محلی وب‌هوک"
                if native == "1":
                    native_attempts += 2
                if native_attempts:
                    assert trace.read_text().splitlines() == ["post"] * native_attempts
                else:
                    assert not trace.exists()
            assert python_retries.read_text().splitlines() == ["retry"] * python_attempts
        finally:
            proxy.shutdown()
            thread.join()
    if rust_worker is not None:
        print(
            "Rust worker confirmed the retry, redelivered after processor loss, and rolled back to Django."
        )
    else:
        print("Both webhook transports matched RabbitMQ retry, bot reply, and processed receipt.")


if __name__ == "__main__":
    main()

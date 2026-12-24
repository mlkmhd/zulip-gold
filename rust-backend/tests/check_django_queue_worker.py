# ruff: noqa: INP001
"""Replay the remaining single-job workers in a private Django and RabbitMQ fixture."""

import argparse
import os
import sys
import tempfile
from base64 import b64encode
from collections.abc import Callable, Iterator
from email.message import EmailMessage
from pathlib import Path
from statistics import median
from time import perf_counter
from unittest.mock import patch
from urllib.parse import unquote, urlsplit
from uuid import uuid4

import django
import orjson
import pika
import pyvips
from check_user_activity_worker import worker_process
from django.test.utils import override_settings
from django.utils.timezone import now
from read_proxy_fixture import (
    validate_fixture,
    validate_local_root,
    verify_private_database,
    wait_until,
)

EMAIL_GATEWAY = "%s@queue-replay.example.test"


def cases() -> Iterator[tuple[str, dict[str, object], Callable[[], bool]]]:
    from zerver.actions.message_send import check_message, do_send_messages
    from zerver.lib.addressee import Addressee
    from zerver.lib.create_user import create_user
    from zerver.lib.email_mirror_helpers import encode_email_address, get_channel_email_token
    from zerver.lib.message import access_message
    from zerver.lib.streams import ensure_stream
    from zerver.lib.upload import upload_message_attachment
    from zerver.lib.users import add_service
    from zerver.models import (
        ImageAttachment,
        Message,
        RealmAuditLog,
        RealmExport,
        UserMessage,
        UserProfile,
    )
    from zerver.models.bots import Service
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.streams import get_stream

    marker = uuid4().hex[:12]
    sender = UserProfile.objects.get(realm__string_id="zulip", delivery_email="hamlet@zulip.com")
    reader = UserProfile.objects.get(realm=sender.realm, delivery_email="othello@zulip.com")
    stream = get_stream("Denmark", sender.realm)
    recipient_id = stream.recipient_id
    assert recipient_id is not None

    def send(addressee: Addressee) -> int:
        message = check_message(
            sender,
            get_client("website"),
            addressee,
            marker,
            no_previews=True,
            disable_external_notifications=True,
        )
        [result] = do_send_messages([message])
        return result.message_id

    message_id = send(Addressee.for_stream(stream, marker))
    receipts = UserMessage.objects.filter(message_id=message_id, user_profile=reader)
    receipts.update(flags=0)
    assert receipts.count() == 1
    yield (
        "deferred_work",
        {
            "type": "mark_stream_messages_as_read",
            "user_profile_id": reader.id,
            "stream_recipient_ids": [recipient_id],
        },
        lambda: receipts.get().flags.read,
    )

    export = RealmExport.objects.create(
        realm=sender.realm,
        acting_user=sender,
        date_requested=now(),
        status=RealmExport.STARTED,
    )
    yield (
        "deferred_work_high_latency",
        {"type": "realm_export", "realm_export_id": export.id, "user_profile_id": sender.id},
        lambda: RealmExport.objects.filter(id=export.id, status=RealmExport.FAILED).exists(),
    )

    cutoff = now().timestamp() - 3
    ensure_stream(sender.realm, f"digest-replay-{marker}", acting_user=sender)
    digest = RealmAuditLog.objects.filter(
        modified_user=reader, event_type=AuditLogEventType.USER_DIGEST_EMAIL_CREATED
    )
    digest_count = digest.count()
    yield (
        "digest_emails",
        {"user_ids": [reader.id], "cutoff": cutoff},
        lambda: digest.count() == digest_count + 1,
    )

    with override_settings(EMAIL_GATEWAY_PATTERN=EMAIL_GATEWAY):
        token = get_channel_email_token(stream, creator=sender, sender=sender)
        address = encode_email_address(stream.name, token)
    email = EmailMessage()
    email["From"], email["To"], email["Subject"] = sender.delivery_email, address, f"mail-{marker}"
    email.set_content(f"Queue replay mail {marker}")
    yield (
        "email_mirror",
        {"rcpt_to": address, "msg_base64": b64encode(email.as_bytes()).decode("ascii")},
        lambda: Message.objects.filter(
            realm_id=sender.realm_id,
            recipient_id=recipient_id,
            content__contains=f"Queue replay mail {marker}",
        ).exists(),
    )

    message = access_message(sender, message_id, is_modifying_message=False)
    rendered = message.rendered_content
    Message.objects.filter(id=message_id).update(rendered_content="<p>Pending replay</p>")
    yield (
        "embed_links",
        {
            "message_id": message_id,
            "message_content": message.content,
            "message_realm_id": sender.realm_id,
            "urls": [],
        },
        lambda: Message.objects.filter(id=message_id, rendered_content=rendered).exists(),
    )

    bot = create_user(
        f"queue-bot-{marker}@zulip.com",
        None,
        sender.realm,
        "Replay bot",
        bot_type=UserProfile.EMBEDDED_BOT,
        bot_owner=sender,
    )
    add_service("helloworld", bot, "", Service.GENERIC, "")
    with patch("zerver.actions.message_send.queue_event_on_commit") as publish:
        send(Addressee.for_user_profile(bot))
    [bot_event] = [args[1] for args, _ in publish.call_args_list if args[0] == "embedded_bots"]
    yield (
        "embedded_bots",
        bot_event,
        lambda: (
            Message.objects.filter(realm_id=bot.realm_id, sender=bot, content="beep boop").exists()
            and UserMessage.objects.get(
                message_id=bot_event["message"]["id"], user_profile=bot
            ).flags.read
        ),
    )

    with patch("zerver.lib.thumbnail.queue_event_on_commit") as publish:
        url, _ = upload_message_attachment(
            f"replay-{marker}.png",
            "image/png",
            pyvips.Image.black(128, 56).pngsave_buffer(),
            sender,
        )
    image = ImageAttachment.objects.get(path_id=url.removeprefix("/user_uploads/"))
    assert not image.thumbnail_metadata
    publish.assert_called_once_with("thumbnail", {"id": image.id, "path_id": image.path_id})
    yield (
        "thumbnail",
        {"id": image.id},
        lambda: bool(ImageAttachment.objects.get(id=image.id).thumbnail_metadata),
    )


def replay(root: Path, work: Path, binary: Path) -> None:
    from zerver.lib.partial import partial

    url = os.environ["ZULIP_RUST_AMQP_URL"]
    address = urlsplit(url)
    vhost = unquote(address.path.removeprefix("/"))
    assert address.scheme == "amqp" and address.hostname == "127.0.0.1" and vhost not in ("", "/")
    worker_settings = work / "single_job_worker_settings.py"
    ack = work / "ack"
    worker_settings.write_text(
        "from importlib import import_module\n"
        "from pathlib import Path\n"
        "from pika.adapters.blocking_connection import BlockingChannel\n"
        f"globals().update({{key: value for key, value in vars(import_module({os.environ['DJANGO_SETTINGS_MODULE']!r})).items() if key.isupper()}})\n"
        "USING_RABBITMQ = DEVELOPMENT = True\nSTAGING = False\n"
        f"DEVELOPMENT_LOG_DIRECTORY = {str(work)!r}\n"
        "RABBITMQ_HOST = '127.0.0.1'\nRABBITMQ_USE_TLS = False\n"
        f"RABBITMQ_PORT = {address.port or 5672}\nRABBITMQ_VHOST = {vhost!r}\n"
        f"EMAIL_GATEWAY_PATTERN = {EMAIL_GATEWAY!r}\n"
        f"QUEUE_ERROR_DIR = {str(work / 'errors')!r}\n"
        "basic_ack = BlockingChannel.basic_ack\n"
        "def traced_ack(self, *args, **kwargs):\n"
        "    basic_ack(self, *args, **kwargs)\n"
        f"    Path({str(ack)!r}).touch()\n"
        "BlockingChannel.basic_ack = traced_ack\n"
    )
    env = {key: value for key, value in os.environ.items() if not key.lower().endswith("_proxy")}
    env.update(
        DJANGO_SETTINGS_MODULE=worker_settings.stem, PYTHONPATH=f"{work}:{os.environ['PYTHONPATH']}"
    )
    manage = str(root / "manage.py")
    timings: dict[str, list[float]] = {"Django": [], "Rust": []}
    with pika.BlockingConnection(pika.URLParameters(url)) as broker:
        channel = broker.channel()
        channel.confirm_delivery()
        mail_queue = "deferred_email_senders"
        mail = channel.queue_declare(mail_queue, durable=True).method
        assert mail.message_count == mail.consumer_count == 0

        def consuming(queue: str) -> bool:
            return channel.queue_declare(queue, passive=True).method.consumer_count == 1

        for use_rust in (False, True):
            for queue, event, complete in cases():
                info = channel.queue_declare(queue, durable=True).method
                assert info.message_count == info.consumer_count == 0
                ack.unlink(missing_ok=True)
                program = binary if use_rust else Path(sys.executable)
                if use_rust:
                    args = [
                        queue,
                        "--",
                        sys.executable,
                        manage,
                        "process_rust_queue_jobs",
                        "--skip-checks",
                        queue,
                    ]
                else:
                    args = [manage, "process_queue", "--skip-checks", "--queue_name", queue]
                with worker_process(program, env, *args):
                    wait_until(partial(consuming, queue), timeout=15)
                    start = perf_counter()
                    channel.basic_publish(
                        "",
                        queue,
                        orjson.dumps(event),
                        pika.BasicProperties(delivery_mode=2),
                        mandatory=True,
                    )
                    wait_until(complete, timeout=15)
                    if not use_rust:
                        wait_until(ack.exists)
                    elapsed = perf_counter() - start
                info = channel.queue_declare(queue, passive=True).method
                assert info.message_count == info.consumer_count == 0
                assert not (work / "errors").exists()
                if queue == "digest_emails":
                    delivery, _, body = channel.basic_get(mail_queue)
                    assert delivery is not None and body is not None
                    assert delivery.delivery_tag is not None
                    mail_event = orjson.loads(body)
                    assert mail_event["template_prefix"] == "zerver/emails/digest"
                    assert mail_event["to_user_ids"] == event["user_ids"]
                    channel.basic_ack(delivery.delivery_tag)
                engine = "Rust" if use_rust else "Django"
                timings[engine].append(elapsed)
                print(f"{engine} {queue}: {elapsed * 1000:.0f} ms")
    for engine, samples in timings.items():
        print(f"{engine} median among the seven idle consumers: {median(samples) * 1000:.0f} ms")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", required=True, type=Path)
    parser.add_argument("--rust-worker", required=True, type=Path)
    args = parser.parse_args()
    root = args.fixture_root.resolve(strict=True)
    validate_local_root(root)
    validate_fixture(root)
    django.setup()
    verify_private_database()
    with tempfile.TemporaryDirectory(prefix="queue-replay-", dir=root) as work:
        replay(root, Path(work), args.rust_worker.resolve(strict=True))


if __name__ == "__main__":
    main()

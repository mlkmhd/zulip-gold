# ruff: noqa: INP001
"""Replay missed-message email scheduling on private PostgreSQL and RabbitMQ."""

import argparse
import json
import os
import subprocess
import sys
import tempfile
from collections.abc import Callable
from contextlib import ExitStack
from datetime import datetime, timedelta
from pathlib import Path
from statistics import median
from time import perf_counter, sleep
from typing import Any
from urllib.parse import unquote, urlsplit
from uuid import uuid4

import django
import pika
from check_user_activity_worker import worker_process
from django.db import connection, transaction
from django.db.models import F
from django.utils.timezone import now
from pika.spec import Queue
from read_proxy_fixture import (
    validate_fixture,
    validate_local_root,
    verify_private_database,
    wait_until,
)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", required=True, type=Path)
    parser.add_argument("--worker", required=True, type=Path)
    args = parser.parse_args()
    root = args.fixture_root.resolve(strict=True)
    validate_local_root(root)
    validate_fixture(root)
    django.setup()
    verify_private_database()

    from zerver.actions.message_send import check_send_private_message
    from zerver.actions.user_settings import do_change_user_setting
    from zerver.lib.create_user import create_user
    from zerver.models import (
        Message,
        NamedUserGroup,
        ScheduledMessageNotificationEmail,
        UserMessage,
        UserProfile,
    )
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups
    from zerver.models.scheduled_jobs import NotificationTriggers
    from zerver.worker.missedmessage_emails import MissedMessageWorker

    url = os.environ["ZULIP_RUST_AMQP_URL"]
    address = urlsplit(url)
    vhost = unquote(address.path.removeprefix("/"))
    if address.scheme != "amqp" or address.hostname != "127.0.0.1" or vhost in ("", "/"):
        raise RuntimeError("an explicit disposable loopback vhost is required")
    assert not ScheduledMessageNotificationEmail.objects.exists()
    author = UserProfile.objects.get(realm__string_id="zulip", delivery_email="hamlet@zulip.com")
    realm = author.realm
    identifier = uuid4().hex[:12]
    reference, rust, disabled = [
        create_user(f"{label}-{identifier}@zulip.com", None, realm, f"Replay {label}")
        for label in ("email-reference", "email-rust", "email-disabled")
    ]
    website = get_client("website")
    group = NamedUserGroup.objects.get(
        realm=realm, name=SystemGroups.EVERYONE, is_system_group=True
    )
    program = args.worker.resolve(strict=True)
    queue_name = "missedmessage_emails"
    email_queue = "email_senders"
    default_delay = timedelta(minutes=5)
    shifted_delay = timedelta(minutes=10)

    def message(user: UserProfile, content: str) -> int:
        return check_send_private_message(author, website, user, content)

    def notice(
        user: UserProfile,
        message_id: int,
        trigger: str = NotificationTriggers.DIRECT_MESSAGE,
        group_id: int | None = None,
    ) -> dict[str, Any]:
        return {
            "user_profile_id": user.id,
            "message_id": message_id,
            "trigger": trigger,
            "mentioned_user_group_id": group_id,
        }

    def schedule(user: UserProfile) -> dict[int, tuple[str, int | None, datetime]]:
        return {
            row.message_id: (row.trigger, row.mentioned_user_group_id, row.scheduled_timestamp)
            for row in ScheduledMessageNotificationEmail.objects.filter(user_profile=user)
        }

    def change_delay(user: UserProfile, delay: timedelta) -> None:
        do_change_user_setting(
            user,
            "email_notifications_batching_period_seconds",
            int(delay.total_seconds()),
            acting_user=user,
        )

    def mark_read(user: UserProfile, id: int) -> None:
        UserMessage.objects.filter(user_profile=user, message_id=id).update(
            flags=F("flags").bitor(1)
        )

    for user in [reference, rust, disabled]:
        change_delay(user, default_delay)
    reference_primary = message(reference, "Visible missed message.")
    rust_primary = message(rust, "Visible missed message.")
    rust_deleted = message(rust, "Deleted before notification ingress.")
    Message.objects.filter(id=rust_deleted).delete()

    reference_worker = MissedMessageWorker()
    reference_started = now()
    reference_worker.consume(notice(reference, reference_primary))
    reference_first = schedule(reference)[reference_primary][2]
    assert reference_started + default_delay <= reference_first <= now() + default_delay
    ds = connection.settings_dict
    env = {
        **os.environ,
        "ZULIP_RUST_DATABASE_URL": (
            f"host={ds['HOST']} port={ds['PORT'] or 5432} dbname={ds['NAME']} user={ds['USER']}"
        ),
    }

    def wait_for(probe: Callable[[], bool]) -> None:
        deadline = perf_counter() + 8
        while not probe():
            assert perf_counter() < deadline, "The expected notification state did not arrive."
            sleep(0.002)

    def wait_for_schedule(user: UserProfile, message_id: int) -> None:
        wait_for(lambda: message_id in schedule(user))

    with (
        tempfile.TemporaryDirectory(prefix="missed-email-", dir=root) as tmp,
        pika.BlockingConnection(pika.URLParameters(url)) as broker,
    ):
        channel = broker.channel()
        for name in (queue_name, email_queue):
            queue = channel.queue_declare(name, durable=True).method
            assert queue.consumer_count == queue.message_count == 0
        channel.confirm_delivery()

        def ingress_info() -> Queue.DeclareOk:
            return channel.queue_declare(queue_name, passive=True).method

        def publish(event: dict[str, Any]) -> None:
            channel.basic_publish(
                "",
                queue_name,
                json.dumps(event),
                pika.BasicProperties(delivery_mode=2),
                mandatory=True,
            )

        with connection.cursor() as cursor:
            cursor.execute(
                """
                ALTER TABLE zulip.zerver_scheduledmessagenotificationemail
                ADD CONSTRAINT fixture_missed_email_failure
                CHECK (user_profile_id <> %s OR message_id <> %s) NOT VALID
                """,
                [rust.id, rust_primary],
            )
        try:
            publish(notice(rust, rust_primary))
            with subprocess.Popen([program], env=env) as failed:
                assert failed.wait(timeout=20) == 1
            wait_until(lambda: ingress_info().message_count == 1)
            assert schedule(rust) == {}
        finally:
            with connection.cursor() as cursor:
                cursor.execute(
                    """
                    ALTER TABLE zulip.zerver_scheduledmessagenotificationemail
                    DROP CONSTRAINT fixture_missed_email_failure
                    """
                )

        def both_waiting() -> bool:
            with connection.cursor() as cursor:
                cursor.execute("SELECT pg_stat_clear_snapshot()")
                cursor.execute(
                    """
                    SELECT count(*) FROM pg_stat_activity
                    WHERE datname = current_database()
                      AND application_name = 'zulip-missed-email-worker'
                      AND wait_event_type = 'Lock'
                    """
                )
                return cursor.fetchone() == (2,)

        rust_started = now()
        with ExitStack() as workers:
            with transaction.atomic(durable=True):
                UserProfile.objects.select_for_update(no_key=True).get(id=rust.id)
                workers.enter_context(worker_process(program, env))
                workers.enter_context(worker_process(program, env))
                wait_until(lambda: ingress_info().consumer_count == 2)
                publish(notice(rust, rust_primary))
                wait_until(both_waiting)
            wait_for_schedule(rust, rust_primary)
        assert ingress_info().consumer_count == ingress_info().message_count == 0
        assert ScheduledMessageNotificationEmail.objects.filter(user_profile=rust).count() == 1
        rust_first = schedule(rust)[rust_primary][2]
        assert rust_started + default_delay <= rust_first <= now() + default_delay

        reference_times = []
        rust_times = []
        with worker_process(program, env):
            wait_until(lambda: ingress_info().consumer_count == 1)
            change_delay(reference, shifted_delay)
            change_delay(rust, shifted_delay)
            reference_time = reference_first + shifted_delay - default_delay
            rust_time = rust_first + shifted_delay - default_delay
            assert schedule(reference)[reference_primary][2] == reference_time
            assert schedule(rust)[rust_primary][2] == rust_time
            assert schedule(reference)[reference_primary][:2] == schedule(rust)[rust_primary][:2]

            for sample in range(5):
                reference_id = message(reference, f"Read after scheduling {sample}.")
                rust_id = message(rust, f"Read after scheduling {sample}.")
                reference_notice = notice(
                    reference, reference_id, NotificationTriggers.MENTION, group.id
                )
                rust_notice = notice(rust, rust_id, NotificationTriggers.MENTION, group.id)
                started = perf_counter()
                reference_worker.consume(reference_notice)
                reference_times.append(perf_counter() - started)
                started = perf_counter()
                publish(rust_notice)
                wait_for_schedule(rust, rust_id)
                rust_times.append(perf_counter() - started)
                assert schedule(reference)[reference_id] == (
                    NotificationTriggers.MENTION,
                    group.id,
                    reference_time,
                )
                assert schedule(rust)[rust_id] == (
                    NotificationTriggers.MENTION,
                    group.id,
                    rust_time,
                )
                mark_read(reference, reference_id)
                mark_read(rust, rust_id)

            for user in (reference, rust):
                redacted = message(user, "Redacted after scheduling.")
                event = notice(user, redacted)
                if user == reference:
                    reference_worker.consume(event)
                else:
                    publish(event)
                    wait_for_schedule(rust, redacted)
                Message.objects.filter(id=redacted).update(content="(deleted)")

            disabled_id = message(disabled, "Notifications were disabled before delivery.")
            publish(notice(disabled, disabled_id))
            wait_for_schedule(disabled, disabled_id)
            do_change_user_setting(
                disabled,
                "enable_offline_email_notifications",
                False,
                acting_user=disabled,
            )

            publish(notice(rust, rust_deleted))
            publish(notice(rust, rust_primary, group_id=-1))
            # A following valid delivery proves both orphaned events were consumed.
            marker = message(rust, "Read before the batch is delivered.")
            mark_read(rust, marker)
            publish(notice(rust, marker))
            wait_for_schedule(rust, marker)
            assert rust_deleted not in schedule(rust)
            assert (
                ScheduledMessageNotificationEmail.objects.filter(
                    user_profile=rust, message_id=rust_primary
                ).count()
                == 1
            )

            delivery_settings = Path(tmp) / "missed_email_delivery_settings.py"
            base_settings = os.environ["DJANGO_SETTINGS_MODULE"]
            delivery_settings.write_text(
                "from importlib import import_module\n"
                f"globals().update({{key: value for key, value in vars(import_module({base_settings!r})).items() if key.isupper()}})\n"
                "USING_RABBITMQ = True\nSTAGING = False\n"
                "RABBITMQ_HOST = '127.0.0.1'\nRABBITMQ_USE_TLS = False\n"
                f"RABBITMQ_PORT = {address.port or 5672}\n"
                f"RABBITMQ_VHOST = {vhost!r}\n"
                "EMAIL_BACKEND = 'django.core.mail.backends.locmem.EmailBackend'\n"
            )
            delivery_env = {
                **env,
                "DJANGO_SETTINGS_MODULE": delivery_settings.stem,
                "PYTHONPATH": f"{tmp}:{env['PYTHONPATH']}",
            }
            emails: dict[int, list[dict[str, Any]]] = {}

            def receive(count: int) -> bool:
                while True:
                    delivery, _, raw = channel.basic_get(email_queue, auto_ack=True)
                    if delivery is None:
                        return sum(map(len, emails.values())) >= count
                    assert raw is not None
                    email = json.loads(raw)
                    [recipient] = email["to_user_ids"]
                    emails.setdefault(recipient, []).append(email)

            ScheduledMessageNotificationEmail.objects.update(
                scheduled_timestamp=now() - timedelta(seconds=1)
            )
            with worker_process(
                Path(sys.executable),
                delivery_env,
                str(root / "manage.py"),
                "process_queue",
                "--queue_name",
                queue_name,
                "--missed-email-delivery-only",
            ):
                wait_until(lambda: receive(2), timeout=15)
                assert not ScheduledMessageNotificationEmail.objects.exists()
                assert set(emails) == {reference.id, rust.id}
                for user in (reference, rust):
                    [email] = emails[user.id]
                    assert email["template_prefix"] == "zerver/emails/missed_message"
                    assert email["context"]["message_count"] == 1
                    body = json.dumps(email["context"])
                    assert "Visible missed message." in body
                    assert "Read after scheduling" not in body and "(deleted)" not in body
                disabled.refresh_from_db()
                assert disabled.last_reminder is None

                # The renderer has had time to observe the empty table. Its
                # next batch is inserted by Rust without signaling Django.
                sleep(0.3)
                change_delay(rust, timedelta(seconds=1))
                late = message(rust, "Arrived while delivery was idle.")
                publish(notice(rust, late))
                wait_until(lambda: receive(3), timeout=12)
                assert "Arrived while delivery was idle." in json.dumps(
                    emails[rust.id][-1]["context"]
                )
                assert not ScheduledMessageNotificationEmail.objects.exists()
                assert ingress_info().consumer_count == 1
                assert channel.queue_declare(email_queue, passive=True).method.consumer_count == 0
        assert ingress_info().consumer_count == ingress_info().message_count == 0

        rollback = message(rust, "Delivered after restoring the Django consumer.")
        publish(notice(rust, rollback))
        with worker_process(
            Path(sys.executable),
            delivery_env,
            str(root / "manage.py"),
            "process_queue",
            "--queue_name",
            queue_name,
        ):
            wait_until(lambda: receive(4), timeout=15)
            assert "Delivered after restoring the Django consumer." in json.dumps(
                emails[rust.id][-1]["context"]
            )
        assert not ScheduledMessageNotificationEmail.objects.exists()
        assert ingress_info().consumer_count == ingress_info().message_count == 0
        print(
            f"Median persistence over five messages: Django {median(reference_times) * 1000:.2f} ms, "
            f"Rust RabbitMQ worker {median(rust_times) * 1000:.2f} ms."
        )
    print("Missed email scheduling and the Django delivery-only worker matched the fixture.")


if __name__ == "__main__":
    main()

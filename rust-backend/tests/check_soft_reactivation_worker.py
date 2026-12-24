# ruff: noqa: INP001
"""Replay native soft reactivation on private PostgreSQL, RabbitMQ, and Memcached."""

import argparse
import json
import os
import subprocess
import tempfile
from contextlib import ExitStack
from pathlib import Path
from statistics import median
from time import perf_counter, sleep
from urllib.parse import urlsplit
from uuid import uuid4

import django
import pika
from check_scheduled_message_workflow import shared_cache
from check_user_activity_worker import worker_process
from django.conf import settings
from django.core.cache import cache
from django.db import connection, transaction
from django.db.models import QuerySet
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
    parser.add_argument("--memcached", required=True, type=Path)
    args = parser.parse_args()
    root = args.fixture_root.resolve(strict=True)
    validate_local_root(root)
    validate_fixture(root)
    django.setup()
    verify_private_database()

    from zerver.actions.streams import bulk_add_subscriptions, bulk_remove_subscriptions
    from zerver.lib.cache import (
        KEY_PREFIX,
        cache_get,
        cache_set,
        realm_user_dicts_cache_key,
        user_profile_by_api_key_cache_key,
        user_profile_by_email_realm_id_cache_key,
        user_profile_by_id_cache_key,
        user_profile_delivery_email_cache_key,
        user_profile_narrow_by_id_cache_key,
    )
    from zerver.lib.create_user import create_user
    from zerver.lib.soft_deactivation import reactivate_user_if_soft_deactivated
    from zerver.lib.streams import create_stream_if_needed
    from zerver.models import Message, RealmAuditLog, Stream, UserMessage, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType

    url = os.environ["ZULIP_RUST_AMQP_URL"]
    address = urlsplit(url)
    if (
        address.scheme != "amqp"
        or address.hostname != "127.0.0.1"
        or address.path in ("", "/", "/%2f", "/%2F")
    ):
        raise RuntimeError("an explicit disposable loopback vhost is required")
    program = args.worker.resolve(strict=True)
    queue_name = "soft_reactivation"
    author = UserProfile.objects.get(realm__string_id="zulip", delivery_email="hamlet@zulip.com")
    realm = author.realm
    website = get_client("website")
    identifier = uuid4().hex[:12]

    with (
        tempfile.TemporaryDirectory(prefix="soft-reactivation-", dir=root) as tmp,
        shared_cache(Path(tmp), args.memcached),
        pika.BlockingConnection(pika.URLParameters(url)) as broker,
    ):
        channel = broker.channel()
        queue = channel.queue_declare(queue_name, durable=True).method
        assert queue.message_count == queue.consumer_count == 0
        channel.confirm_delivery()
        reference, rust = [
            create_user(f"{label}-{identifier}@zulip.com", None, realm, f"Replay {label}")
            for label in ("reference", "rust")
        ]
        users = [reference, rust]
        private, former = [
            create_stream_if_needed(realm, f"{label} {identifier}", invite_only=True)[0]
            for label in ("Reactivated", "Unsubscribed")
        ]

        def messages(stream: Stream, count: int, content: str) -> list[int]:
            recipient = stream.recipient_id
            assert recipient is not None
            written = Message.objects.bulk_create(
                [
                    Message(
                        sender=author,
                        realm=realm,
                        recipient_id=recipient,
                        subject="Reactivation replay",
                        content=content,
                        date_sent=now(),
                        sending_client=website,
                        is_channel_message=True,
                    )
                    for _ in range(count)
                ],
                batch_size=2000,
            )
            return [message.id for message in written]

        bulk_add_subscriptions(realm, [private, former], users, acting_user=author)
        [start] = messages(private, 1, "Already at the cursor.")
        [first_seen] = messages(private, 1, "Visible before unsubscribe.")
        [second_seen] = messages(former, 1, "Still visible from the former subscription.")
        [flagged] = messages(private, 1, "Already flagged.")
        UserMessage.objects.bulk_create(
            [UserMessage(user_profile=user, message_id=flagged, flags=1) for user in users]
        )
        bulk_remove_subscriptions(realm, users, [private, former], acting_user=author)
        messages(private, 1, "Private message during the gap.")
        bulk_add_subscriptions(realm, [private], users, acting_user=author)
        new = messages(private, 10003, "Visible since resubscribing.")
        messages(former, 1, "The old channel has a new private message.")
        missing = [first_seen, second_seen, *new]
        expected = [(id, int(id == flagged)) for id in sorted([flagged, *missing])]

        def audit(user: UserProfile) -> QuerySet[RealmAuditLog]:
            return RealmAuditLog.objects.filter(
                realm=realm, modified_user=user, event_type=AuditLogEventType.USER_SOFT_ACTIVATED
            )

        def reset(user: UserProfile) -> None:
            UserMessage.objects.filter(user_profile=user, message_id__in=missing).delete()
            audit(user).delete()
            UserProfile.objects.filter(id=user.id).update(
                long_term_idle=True, last_active_message_id=start
            )
            user.refresh_from_db()

        def receipts(user: UserProfile) -> list[tuple[int, int]]:
            return list(
                UserMessage.objects.filter(user_profile=user)
                .order_by("message_id")
                .values_list("message_id", "flags")
            )

        def check_completed(user: UserProfile) -> None:
            user.refresh_from_db()
            assert not user.long_term_idle and user.last_active_message_id == new[-1]
            assert receipts(user) == expected
            [entry] = audit(user)
            assert entry.acting_user is None and not entry.backfilled and entry.extra_data == {}

        suffixes = [
            user_profile_by_id_cache_key(rust.id),
            user_profile_narrow_by_id_cache_key(rust.id),
            user_profile_by_api_key_cache_key(rust.api_key),
            user_profile_by_email_realm_id_cache_key(rust.email, realm.id),
            user_profile_delivery_email_cache_key(rust.delivery_email, realm.id),
            realm_user_dicts_cache_key(realm.id),
        ]

        def warm_cache() -> None:
            for key in suffixes:
                cache_set(key, "fixture stale profile", pickled_tupled=False)
                assert cache_get(key) == "fixture stale profile"

        def cache_cleared() -> bool:
            return all(cache_get(key) is None for key in suffixes)

        def wait_for_invalidation() -> None:
            deadline = perf_counter() + 8
            while not cache_cleared():
                assert perf_counter() < deadline, "The worker did not invalidate the profile cache."
                sleep(0.002)

        manifest = Path(tmp) / "profile-cache.json"
        manifest.write_text(
            json.dumps(
                {
                    "address": settings.CACHES["default"]["LOCATION"],
                    "key_prefixes": [
                        cache.make_key(KEY_PREFIX + suffixes[0]).removesuffix(suffixes[0])
                    ],
                    "cross_realm_bot_emails": sorted(settings.CROSS_REALM_BOT_EMAILS),
                }
            )
        )
        ds = connection.settings_dict
        env = {
            **os.environ,
            "ZULIP_RUST_DATABASE_URL": (
                f"host={ds['HOST']} port={ds['PORT'] or 5432} dbname={ds['NAME']} user={ds['USER']}"
            ),
            "ZULIP_RUST_API_KEY_CACHE_MANIFEST": str(manifest),
        }

        def publish(user: UserProfile) -> None:
            channel.basic_publish(
                "",
                queue_name,
                json.dumps({"type": "soft_reactivate", "user_profile_id": user.id}),
                pika.BasicProperties(delivery_mode=2),
                mandatory=True,
            )

        def queue_info() -> Queue.DeclareOk:
            return channel.queue_declare(queue_name, passive=True).method

        reference_times = []
        for _ in range(3):
            reset(reference)
            started = perf_counter()
            assert reactivate_user_if_soft_deactivated(reference) is not None
            reference_times.append(perf_counter() - started)
            check_completed(reference)

        reset(rust)
        warm_cache()
        # Fail the first receipt of the second batch to verify the committed
        # checkpoint and exercise RabbitMQ redelivery from that checkpoint.
        with connection.cursor() as cursor:
            cursor.execute(
                """
                ALTER TABLE zulip.zerver_usermessage
                ADD CONSTRAINT fixture_soft_reactivation_failure
                CHECK (user_profile_id <> %s OR message_id <> %s) NOT VALID
                """,
                [rust.id, missing[10000]],
            )
        try:
            publish(rust)
            with subprocess.Popen([program], env=env) as failed:
                assert failed.wait(timeout=20) == 1
            wait_until(lambda: queue_info().message_count == 1)
            rust.refresh_from_db()
            assert rust.long_term_idle and rust.last_active_message_id == missing[9999]
            assert receipts(rust) == expected[:10001]
            assert not audit(rust).exists()
            assert not cache_cleared()
        finally:
            with connection.cursor() as cursor:
                cursor.execute(
                    """
                    ALTER TABLE zulip.zerver_usermessage
                    DROP CONSTRAINT fixture_soft_reactivation_failure
                    """
                )

        def both_waiting() -> bool:
            with connection.cursor() as cursor:
                cursor.execute("SELECT pg_stat_clear_snapshot()")
                cursor.execute(
                    """
                    SELECT count(*) FROM pg_stat_activity
                    WHERE datname = current_database()
                      AND application_name = 'zulip-soft-reactivation-worker'
                      AND wait_event_type = 'Lock'
                    """
                )
                return cursor.fetchone() == (2,)

        with ExitStack() as workers:
            with transaction.atomic(durable=True):
                UserProfile.objects.select_for_update(no_key=True).get(id=rust.id)
                first = workers.enter_context(worker_process(program, env))
                second = workers.enter_context(worker_process(program, env))
                wait_until(lambda: queue_info().consumer_count == 2)
                publish(rust)
                wait_until(both_waiting)
                assert first.poll() is None and second.poll() is None
            wait_for_invalidation()
        check_completed(rust)
        assert cache_cleared() and queue_info().message_count == 0

        rust_times = []
        with worker_process(program, env):
            wait_until(lambda: queue_info().consumer_count == 1)
            for _ in range(3):
                reset(rust)
                warm_cache()
                started = perf_counter()
                publish(rust)
                wait_for_invalidation()
                rust_times.append(perf_counter() - started)
                check_completed(rust)
            warm_cache()
            publish(rust)
            wait_for_invalidation()
            check_completed(rust)
        queue = queue_info()
        assert queue.consumer_count == queue.message_count == 0
        print(
            f"Median full reactivation over three runs: Django {median(reference_times) * 1000:.2f} ms, "
            f"Rust RabbitMQ worker {median(rust_times) * 1000:.2f} ms."
        )
    print(
        "Soft reactivation matched Django and resumed a committed batch without duplicating audit entries."
    )


if __name__ == "__main__":
    main()

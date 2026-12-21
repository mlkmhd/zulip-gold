# ruff: noqa: INP001
"""Replay a user activity shard on a fresh PostgreSQL database and RabbitMQ vhost."""

import json
import os
import subprocess
import sys
import time
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

import pika
import psycopg2
from pika.adapters.blocking_connection import BlockingChannel
from psycopg2 import extensions


@contextmanager
def worker_process(
    binary: Path, env: dict[str, str], *args: str
) -> Iterator[subprocess.Popen[bytes]]:
    with subprocess.Popen([binary, *args], env=env) as worker:
        try:
            yield worker
        finally:
            worker.terminate()
            assert worker.wait(timeout=15) == 0


def check_intervals(
    binary: Path, env: dict[str, str], cursor: extensions.cursor, channel: BlockingChannel
) -> None:
    queue_name = "user_activity_interval"
    queue = channel.queue_declare(queue_name, durable=True).method
    assert queue.consumer_count == queue.message_count == 0
    start = 1800000000.25
    for user, offset in [(2, 0), (2, 900), (2, -300), (2, 4000), (2, 3900), (4, 250)]:
        body = json.dumps({"user_profile_id": user, "time": start + offset})
        channel.basic_publish(
            "", queue_name, body, pika.BasicProperties(delivery_mode=2), mandatory=True
        )

    def rows() -> list[tuple[int, float, float]]:
        cursor.execute("""
            SELECT user_profile_id,
                   extract(epoch FROM start)::double precision,
                   extract(epoch FROM "end")::double precision
            FROM zulip.zerver_useractivityinterval ORDER BY user_profile_id, start
        """)
        return cursor.fetchall()

    expected = [
        (2, start - 300, start + 1800),
        (2, start + 3900, start + 4900),
        (4, start + 250, start + 1150),
    ]
    with worker_process(binary, env, "intervals") as worker:
        deadline = time.monotonic() + 15
        while rows() != expected and time.monotonic() < deadline:
            assert worker.poll() is None
            time.sleep(0.1)
        assert rows() == expected

    queue = channel.queue_declare(queue_name, passive=True).method
    assert queue.consumer_count == queue.message_count == 0


def main(binary: Path) -> None:
    dsn = os.environ["ZULIP_RUST_DATABASE_URL"]
    amqp_url = os.environ["ZULIP_RUST_AMQP_URL"]
    env = {
        **os.environ,
        "ZULIP_RUST_USER_ACTIVITY_SHARDS": "2",
        "ZULIP_RUST_USER_ACTIVITY_SHARD": "1",
    }
    queue_name = "user_activity_shard1"
    with psycopg2.connect(dsn) as database, database.cursor() as cursor:
        # Fail before touching any existing Zulip schema.
        cursor.execute("""
            CREATE SCHEMA zulip;
            CREATE TABLE zulip.zerver_userprofile (id integer PRIMARY KEY);
            INSERT INTO zulip.zerver_userprofile VALUES (2), (4);
            CREATE TABLE zulip.zerver_useractivity (
                user_profile_id integer,
                client_id integer,
                query varchar(50),
                count integer NOT NULL,
                last_visit timestamp with time zone NOT NULL,
                PRIMARY KEY (user_profile_id, client_id, query)
            );
            CREATE TABLE zulip.zerver_useractivityinterval (
                id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
                user_profile_id integer REFERENCES zulip.zerver_userprofile (id),
                start timestamp with time zone NOT NULL,
                "end" timestamp with time zone NOT NULL
            );
            INSERT INTO zulip.zerver_useractivity
            VALUES (2, 1, 'get_events', 5, to_timestamp(1800000010));
        """)
        database.commit()

        with pika.BlockingConnection(pika.URLParameters(amqp_url)) as broker:
            channel = broker.channel()
            queue = channel.queue_declare(queue_name, durable=True).method
            assert queue.consumer_count == queue.message_count == 0
            channel.confirm_delivery()
            events = [
                (2, 1, "get_events", 1800000001.25),
                (2, 1, "get_events", 1800000005),
                (2, 2, "get_events", 1800000001.75),
                (4, 1, "get_messages", 1400000007.5),
            ] * 25
            for user, client, query, timestamp in events:
                body = json.dumps(
                    {
                        "user_profile_id": user,
                        "client_id": client,
                        "query": query,
                        "time": timestamp,
                    }
                )
                channel.basic_publish(
                    "", queue_name, body, pika.BasicProperties(delivery_mode=2), mandatory=True
                )

            def rows() -> list[tuple[int, int, str, int, float]]:
                cursor.execute("""
                    SELECT user_profile_id, client_id, query, count,
                           extract(epoch FROM last_visit)::double precision
                    FROM zulip.zerver_useractivity ORDER BY user_profile_id, client_id, query
                """)
                return cursor.fetchall()

            # Inject a database failure in the first attempt. The full batch
            # has to survive the worker exit without partially writing data.
            cursor.execute("""
                ALTER TABLE zulip.zerver_useractivity
                ADD CONSTRAINT fixture_database_failure CHECK (client_id <> 2)
            """)
            database.commit()
            result = subprocess.run([binary], env=env, timeout=15, check=False)
            assert result.returncode != 0
            assert rows() == [(2, 1, "get_events", 5, 1800000010)]
            assert channel.queue_declare(queue_name, passive=True).method.message_count == 100
            cursor.execute("""
                ALTER TABLE zulip.zerver_useractivity DROP CONSTRAINT fixture_database_failure
            """)
            database.commit()

            # Extra delivery forces both a full batch and a timed partial batch.
            body = json.dumps(
                {
                    "user_profile_id": 4,
                    "client_id": 1,
                    "query": "get_messages",
                    "time": 1497452569.7323925,
                }
            )
            channel.basic_publish(
                "", queue_name, body, pika.BasicProperties(delivery_mode=2), mandatory=True
            )
            expected = [
                (2, 1, "get_events", 55, 1800000010),
                (2, 2, "get_events", 25, 1800000001.75),
                (4, 1, "get_messages", 26, 1497452569.732393),
            ]
            with worker_process(binary, env) as worker:
                deadline = time.monotonic() + 15
                while rows() != expected and time.monotonic() < deadline:
                    assert worker.poll() is None
                    time.sleep(0.1)
                assert rows() == expected

            # Closing the connection causes all unacknowledged deliveries to
            # return to the queue. The final depth checks the broker's state.
            queue = channel.queue_declare(queue_name, passive=True).method
            assert queue.consumer_count == queue.message_count == 0
            check_intervals(binary, env, cursor, channel)
    print("Activity worker stored 101 deliveries after replaying a failed 100-delivery batch.")
    print("Activity interval worker applied six deliveries in order.")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())

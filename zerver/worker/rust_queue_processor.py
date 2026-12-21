import logging
import os
import signal
import sys
from collections.abc import Callable
from contextlib import AbstractContextManager
from typing import Any, BinaryIO

import orjson
import sentry_sdk
from django.core.management.base import CommandError

from zerver.worker.base import QueueProcessingWorker

MAX_FRAME_SIZE = 64 * 1024 * 1024


def read_job(source: BinaryIO) -> dict[str, Any] | None:
    header = source.read(4)
    if not header:
        return None
    size = int.from_bytes(header, "big")
    if len(header) != 4 or size == 0 or size > MAX_FRAME_SIZE:
        raise CommandError("Invalid job frame")
    payload = source.read(size)
    if len(payload) != size:
        raise CommandError("Incomplete job frame")
    event = orjson.loads(payload)
    if not isinstance(event, dict):
        raise CommandError("Job must be a JSON object")
    return event


def process_rust_queue_jobs(
    protocol: bytes,
    make_worker: Callable[[], AbstractContextManager[QueueProcessingWorker]],
    *,
    identify_queue: bool = False,
) -> None:
    if sys.stdin.isatty() or sys.stdout.isatty():
        raise CommandError("Rust queue jobs require a private input and output pipe")
    # The parent closes stdin after its last delivery. Keep the child alive
    # to finish that delivery if the supervisor signals the process group.
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    logging.basicConfig()
    sys.stdout.flush()
    with os.fdopen(os.dup(sys.stdout.fileno()), "wb") as channel:
        os.dup2(sys.stderr.fileno(), sys.stdout.fileno())
        with make_worker() as worker:
            handshake = protocol
            if identify_queue:
                queue = worker.queue_name.encode("ascii")
                handshake += bytes([len(queue)]) + queue
            process_jobs(worker, handshake, sys.stdin.buffer, channel)


def process_jobs(
    worker: QueueProcessingWorker, handshake: bytes, source: BinaryIO, channel: BinaryIO
) -> None:
    retries: list[str] = []

    def capture_retry(queue_name: str, event: dict[str, Any]) -> None:
        assert queue_name == worker.queue_name
        # Serialize now, just as the regular RabbitMQ publisher does.
        # A later service for the same bot can update the event again.
        retries.append(orjson.dumps(event).decode("utf-8"))

    worker.publish_retry = capture_retry
    channel.write(handshake)
    channel.flush()
    while (job := read_job(source)) is not None:
        retries.clear()
        with sentry_sdk.isolation_scope() as scope:
            scope.set_tag("queue_worker", worker.queue_name)
            worker.consume_single_event(job)
        reply = orjson.dumps(retries)
        if len(reply) > MAX_FRAME_SIZE:
            raise CommandError("Retry frame is too large")
        channel.write(len(reply).to_bytes(4, "big"))
        channel.write(reply)
        channel.flush()

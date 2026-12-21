from contextlib import nullcontext
from typing import Any

from django.conf import settings
from django.core.management.base import CommandParser
from typing_extensions import override

from zerver.lib.management import ZulipBaseCommand
from zerver.lib.push_notifications import initialize_push_notifications
from zerver.worker.missedmessage_mobile_notifications import PushNotificationsWorker
from zerver.worker.rust_queue_processor import process_rust_queue_jobs

QUEUE = PushNotificationsWorker.queue_name
SHARD_PREFIX = f"{QUEUE}_shard"


class Command(ZulipBaseCommand):
    help = "Process private mobile notification jobs received from the Rust queue worker"

    @override
    def add_arguments(self, parser: CommandParser) -> None:
        shards = settings.MOBILE_NOTIFICATIONS_SHARDS
        queues = (
            [QUEUE] if shards <= 1 else [f"{SHARD_PREFIX}{num}" for num in range(1, shards + 1)]
        )
        parser.add_argument("queue", choices=queues)

    @override
    def handle(self, *args: Any, **options: Any) -> None:
        queue = options["queue"]
        worker_num = None if queue == QUEUE else int(queue.removeprefix(SHARD_PREFIX))

        def make_worker() -> nullcontext[PushNotificationsWorker]:
            worker = PushNotificationsWorker(worker_num=worker_num)
            initialize_push_notifications()
            return nullcontext(worker)

        process_rust_queue_jobs(b"ZMP1", make_worker, identify_queue=True)

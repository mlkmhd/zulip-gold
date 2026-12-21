from contextlib import nullcontext
from typing import Any

from django.core.management.base import CommandError, CommandParser
from typing_extensions import override

from zerver.lib.management import ZulipBaseCommand
from zerver.worker.base import LoopQueueProcessingWorker, QueueProcessingWorker
from zerver.worker.queue_processors import get_worker
from zerver.worker.rust_queue_processor import process_rust_queue_jobs

QUEUES = (
    "deferred_work",
    "deferred_work_high_latency",
    "digest_emails",
    "email_mirror",
    "embed_links",
    "embedded_bots",
    "thumbnail",
)


class Command(ZulipBaseCommand):
    help = "Process private jobs received from the Rust queue worker"

    @override
    def add_arguments(self, parser: CommandParser) -> None:
        parser.add_argument("queue", choices=QUEUES)

    @override
    def handle(self, *args: Any, **options: Any) -> None:
        def make_worker() -> nullcontext[QueueProcessingWorker]:
            worker = get_worker(options["queue"])
            if isinstance(worker, LoopQueueProcessingWorker):
                raise CommandError("The Rust job processor only supports single-job workers")
            return nullcontext(worker)

        process_rust_queue_jobs(b"ZDJ1", make_worker, identify_queue=True)

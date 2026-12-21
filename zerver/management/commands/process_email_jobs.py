from collections.abc import Iterator
from contextlib import contextmanager
from typing import Any

from django.core.management.base import CommandParser
from typing_extensions import override

from zerver.lib.management import ZulipBaseCommand
from zerver.worker.deferred_email_senders import DeferredEmailSenderWorker
from zerver.worker.email_senders import ImmediateEmailSenderWorker
from zerver.worker.email_senders_base import EmailSendingWorker
from zerver.worker.rust_queue_processor import process_rust_queue_jobs

QUEUES = {
    ImmediateEmailSenderWorker.queue_name: (ImmediateEmailSenderWorker, b"ZEM1"),
    DeferredEmailSenderWorker.queue_name: (DeferredEmailSenderWorker, b"ZED1"),
}


class Command(ZulipBaseCommand):
    help = "Process private email jobs received from the Rust queue worker"

    @override
    def add_arguments(self, parser: CommandParser) -> None:
        parser.add_argument("queue", choices=QUEUES)

    @override
    def handle(self, *args: Any, **options: Any) -> None:
        worker_class, protocol = QUEUES[options["queue"]]

        @contextmanager
        def make_worker() -> Iterator[EmailSendingWorker]:
            worker = worker_class()
            try:
                yield worker
            finally:
                worker.close_smtp_connection()

        process_rust_queue_jobs(protocol, make_worker)

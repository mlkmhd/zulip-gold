from contextlib import nullcontext
from typing import Any

from typing_extensions import override

from zerver.lib.management import ZulipBaseCommand
from zerver.worker.outgoing_webhooks import OutgoingWebhookWorker
from zerver.worker.rust_queue_processor import process_rust_queue_jobs


class Command(ZulipBaseCommand):
    help = "Process private outgoing webhook jobs received from the Rust queue worker"

    @override
    def handle(self, *args: Any, **options: Any) -> None:
        process_rust_queue_jobs(b"ZWH1", lambda: nullcontext(OutgoingWebhookWorker()))

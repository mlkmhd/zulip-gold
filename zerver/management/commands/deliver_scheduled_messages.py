import subprocess
import sys
import time
from argparse import ArgumentParser
from datetime import timedelta
from pathlib import Path
from typing import Any

from django.core.management.base import CommandError
from django.utils.timezone import now as timezone_now
from typing_extensions import override

from zerver.actions.scheduled_messages import try_deliver_one_scheduled_message
from zerver.lib.management import ZulipBaseCommand


## Setup ##
class Command(ZulipBaseCommand):
    help = """Deliver scheduled messages from the ScheduledMessage table.
Run this command under supervisor.

This management command is run via supervisor.

Usage: ./manage.py deliver_scheduled_messages
"""

    @override
    def add_arguments(self, parser: ArgumentParser) -> None:
        parser.add_argument("--once", action="store_true", help="Try one due job and exit.")
        parser.add_argument(
            "--rust-worker",
            type=Path,
            help="Try the Rust worker before delivering an unsupported job through Django.",
        )

    def deliver_one(self, rust_worker: Path | None) -> bool:
        if rust_worker is not None:
            result = subprocess.run([rust_worker], check=False).returncode
            match result:
                case 0:
                    return True
                case 3:
                    return False
                case 4:
                    pass
                case _:
                    raise CommandError(f"Rust scheduled worker exited with status {result}")
        return try_deliver_one_scheduled_message()

    @override
    def handle(self, *args: Any, **options: Any) -> None:
        if options["once"]:
            if not self.deliver_one(options["rust_worker"]):
                sys.exit(3)
            return
        try:
            while True:
                if self.deliver_one(options["rust_worker"]):
                    continue

                # If there's no overdue scheduled messages, go to sleep until the next minute.
                cur_time = timezone_now()
                time_next_min = (cur_time + timedelta(minutes=1)).replace(second=0, microsecond=0)
                sleep_time = (time_next_min - cur_time).total_seconds()
                time.sleep(sleep_time)
        except KeyboardInterrupt:
            pass

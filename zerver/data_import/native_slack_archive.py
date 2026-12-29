"""Use the staged Rust extractor for Slack imports when configured."""

import logging
import os
import subprocess
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory


@contextmanager
def native_slack_archive(source: str) -> Iterator[str | None]:
    binary = os.environ.get("ZULIP_RUST_SLACK_ARCHIVE_BIN")
    if not binary:
        yield None
        return

    with TemporaryDirectory(dir=Path(source).absolute().parent, prefix="slack-export-") as scratch:
        extracted = Path(scratch) / "files"
        try:
            result = subprocess.run(
                [binary, "unpack-slack-export", source, str(extracted)],
                capture_output=True,
                check=False,
            )
        except OSError:
            logging.warning("Could not start the staged Slack archive extractor")
        else:
            if result.returncode == 0 and extracted.is_dir():
                yield str(extracted)
                return
        yield None

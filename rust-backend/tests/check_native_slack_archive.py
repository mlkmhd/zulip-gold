# ruff: noqa: INP001
"""Compare Rust extraction with the existing Slack export filename and data handling."""

import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch
from zipfile import ZipFile

from zerver.data_import.native_slack_archive import native_slack_archive

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = ROOT / "zerver/tests/fixtures/slack_fixtures"


def compare_archive(binary: Path, source: Path, destination: Path) -> None:
    expected = {}
    with ZipFile(source) as archive:
        for entry in archive.infolist():
            if entry.is_dir():
                continue
            name = entry.filename
            if not entry.flag_bits & 0x800:
                name = name.encode("cp437").decode("utf-8")
            expected[name] = archive.read(entry)

    command = [binary, "unpack-slack-export", source, destination]
    subprocess.run(command, check=True)
    actual = {
        path.relative_to(destination).as_posix(): path.read_bytes()
        for path in destination.rglob("*")
        if path.is_file()
    }
    assert actual == expected

    with patch.dict("os.environ", {"ZULIP_RUST_SLACK_ARCHIVE_BIN": str(binary)}):
        with native_slack_archive(str(source)) as staged:
            assert staged is not None
            extracted = Path(staged)
            assert {
                path.relative_to(extracted).as_posix(): path.read_bytes()
                for path in extracted.rglob("*")
                if path.is_file()
            } == expected
        assert not extracted.exists()

    repeated = subprocess.run(command, check=False, capture_output=True)
    assert repeated.returncode != 0
    assert {
        path.relative_to(destination).as_posix(): path.read_bytes()
        for path in destination.rglob("*")
        if path.is_file()
    } == expected


def main() -> None:
    binary = Path(sys.argv[1]).resolve()
    with TemporaryDirectory() as work:
        scratch = Path(work)
        for name in ("test_slack_importer", "test_unicode_slack_importer"):
            compare_archive(binary, FIXTURES / f"{name}.zip", scratch / name)

        source = scratch / "unsupported.zip"
        destination = scratch / "unsupported"
        with ZipFile(source, "w") as archive:
            archive.writestr("channels.json", "[]")
            archive.writestr("notes.txt", "This is not part of a Slack export.")
        failed = subprocess.run(
            [binary, "unpack-slack-export", source, destination],
            check=False,
            capture_output=True,
        )
        assert failed.returncode != 0
        assert b"not a valid Slack export" in failed.stderr
        assert not destination.exists()
        with (
            patch.dict("os.environ", {"ZULIP_RUST_SLACK_ARCHIVE_BIN": str(binary)}),
            native_slack_archive(str(source)) as staged,
        ):
            assert staged is None
        with (
            patch.dict("os.environ", {"ZULIP_RUST_SLACK_ARCHIVE_BIN": ""}),
            native_slack_archive(str(source)) as staged,
        ):
            assert staged is None
    print("Rust extracted both Slack export fixtures with the original names and contents.")


if __name__ == "__main__":
    main()

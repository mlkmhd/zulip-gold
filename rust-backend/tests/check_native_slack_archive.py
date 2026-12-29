# ruff: noqa: INP001
"""Compare Rust extraction with the existing Slack export filename and data handling."""

import json
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch
from zipfile import ZipFile

from zerver.data_import.native_slack_archive import native_slack_archive, native_slack_messages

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
            compare_message_days(extracted)
        assert not extracted.exists()

    repeated = subprocess.run(command, check=False, capture_output=True)
    assert repeated.returncode != 0
    assert {
        path.relative_to(destination).as_posix(): path.read_bytes()
        for path in destination.rglob("*")
        if path.is_file()
    } == expected


def compare_message_days(directory: Path) -> None:
    days: dict[str, list[str]] = {}
    for channel in sorted(directory.iterdir()):
        if channel.is_dir():
            for day in channel.glob("*.json"):
                if day.stem[:1].isdigit():
                    days.setdefault(day.name, []).append(channel.name)
    for day, names in days.items():
        expected = []
        for name in names:
            for item in json.loads((directory / name / day).read_text()):
                if (
                    item.get("user") == "U00"
                    or item.get("mimetype") == "application/vnd.slack-docs"
                ):
                    continue
                expected.append({**item, "channel_name": name})
        expected.sort(key=lambda item: float(item["ts"]))
        assert (
            native_slack_messages(str(directory), day, [(name, "channel") for name in names])
            == expected
        )


def compare_mixed_conversations(directory: Path) -> None:
    file = "2015-11-05.json"
    records = {
        "first": [
            {"ts": "10.250", "text": "first equal timestamp"},
            {"ts": "11", "user": "U00"},
        ],
        "group": [
            {"ts": "9", "text": "first message"},
            {"ts": "19", "mimetype": "application/vnd.slack-docs"},
        ],
        "private": [{"ts": "10.25", "text": "second equal timestamp"}],
    }
    for name, messages in records.items():
        (directory / name).mkdir()
        (directory / name / file).write_text(json.dumps(messages))
    conversations = [
        ("first", "channel"),
        ("group", "group_direct_message"),
        ("private", "direct_message"),
    ]
    assert native_slack_messages(str(directory), file, conversations) == [
        {**records["group"][0], "mpim_name": "group"},
        {**records["first"][0], "channel_name": "first"},
        {**records["private"][0], "pm_name": "private"},
    ]
    assert native_slack_messages(str(directory), "missing.json", conversations) is None


def compare_message_text(binary: Path) -> None:
    source = FIXTURES.parent / "slack_message_conversion.json"
    fixtures = json.loads(source.read_text())["regular_tests"]
    requests = [{"text": fixture["input"]} for fixture in fixtures]
    requests.append(
        {
            "text": "Hi <@U08RGD1RD|john>: <#C5Z73A7RA|general> <mailto:john@example.test>",
            "users": [
                {"slack_id": "U08RGD1RD", "id": 540, "name": "john", "full_name": "John Doe"}
            ],
            "channels": [{"slack_id": "C5Z73A7RA", "name": "general"}],
        }
    )
    result = subprocess.run(
        [binary, "convert-slack-text"],
        input="".join(json.dumps(request) + "\n" for request in requests),
        check=True,
        capture_output=True,
        text=True,
    )
    converted = [json.loads(line) for line in result.stdout.splitlines()]
    for fixture, row in zip(fixtures, converted[:-1], strict=True):
        assert row["text"] == fixture["conversion_output"], fixture["name"]
    assert converted[-1] == {
        "text": "Hi @**John Doe**: #**general** mailto:john@example.test",
        "mentioned_users": [540],
        "has_link": True,
    }


def main() -> None:
    binary = Path(sys.argv[1]).resolve()
    compare_message_text(binary)
    with TemporaryDirectory() as work:
        scratch = Path(work)
        for name in ("test_slack_importer", "test_unicode_slack_importer"):
            compare_archive(binary, FIXTURES / f"{name}.zip", scratch / name)

        with patch.dict("os.environ", {"ZULIP_RUST_SLACK_ARCHIVE_BIN": str(binary)}):
            compare_mixed_conversations(scratch)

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

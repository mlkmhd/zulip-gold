# ruff: noqa: INP001
"""Compare Rust extraction with the existing Slack export filename and data handling."""

import json
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch
from zipfile import ZipFile

from zerver.data_import.native_slack_archive import (
    native_slack_archive,
    native_slack_conversation_plan,
    native_slack_emojis,
    native_slack_idle_ids,
    native_slack_messages,
    native_slack_present_uploads,
    native_slack_profile_fields,
    native_slack_profile_plan,
    native_slack_thread_summary,
)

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
            compare_conversation_plan(extracted)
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


def compare_conversation_plan(directory: Path) -> None:
    data = {}
    for archive in ("channels", "groups", "mpims", "dms"):
        path = directory / f"{archive}.json"
        data[archive] = json.loads(path.read_text()) if path.exists() else []
    all_members = sorted(
        {member for entries in data.values() for row in entries for member in row["members"]}
    )
    users = {member: index // 2 for index, member in enumerate(all_members)}
    plan = native_slack_conversation_plan(str(directory), users)
    assert plan is not None
    expected_recipients = []
    next_default_id = 0
    for name in ("channels", "groups"):
        for row in data[name]:
            stream_id = len(expected_recipients)
            is_default = row["name"] in {"general", "random"} and not row["is_archived"]
            assert plan["channels"][stream_id] == {
                "name": row["name"],
                "slack_id": row["id"],
                "stream_id": stream_id,
                "recipient_id": stream_id,
                "created": float(row["created"]),
                "description": row["purpose"]["value"],
                "archived": row["is_archived"],
                "private": name == "groups",
                "default_id": next_default_id if is_default else None,
            }
            next_default_id += is_default
            expected_recipients.append(row["members"])
    assert len(plan["channels"]) == len(expected_recipients)
    group_id = 0
    for name in ("mpims", "dms"):
        for row in data[name]:
            assert plan["direct_messages"][group_id] == {
                "slack_id": row["id"],
                "name": row["name"] if name == "mpims" else None,
                "group_id": group_id,
                "recipient_id": len(expected_recipients),
                "group_size": len(row["members"]) if name == "mpims" else len(set(row["members"])),
            }
            expected_recipients.append(row["members"])
            group_id += 1
    assert len(plan["direct_messages"]) == group_id
    expected_subscriptions = []
    for recipient_id, members in enumerate(expected_recipients):
        for user in dict.fromkeys(users[member] for member in members):
            expected_subscriptions.append(
                {
                    "subscription_id": len(expected_subscriptions),
                    "user_id": user,
                    "recipient_id": recipient_id,
                }
            )
    assert plan["subscriptions"] == expected_subscriptions
    if all_members:
        assert native_slack_conversation_plan(str(directory), {}) is None


def compare_mixed_conversation_plan(directory: Path) -> None:
    directory.mkdir()
    (directory / "channels.json").write_text(
        json.dumps(
            [
                {
                    "id": "C1",
                    "name": "general",
                    "is_archived": False,
                    "created": "1.5",
                    "purpose": {"value": "first\nline"},
                    "members": ["U1", "U2", "U1"],
                },
                {
                    "id": "C2",
                    "name": "random",
                    "is_archived": True,
                    "created": 2,
                    "purpose": {"value": "archived"},
                    "members": [],
                },
            ]
        )
    )
    (directory / "groups.json").write_text(
        json.dumps(
            [
                {
                    "id": "G1",
                    "name": "private",
                    "is_archived": False,
                    "created": 3,
                    "purpose": {"value": ""},
                    "members": ["U3", "U2"],
                },
            ]
        )
    )
    (directory / "mpims.json").write_text(
        json.dumps(
            [
                {"id": "M1", "name": "multiparty", "members": ["U1", "U2", "U3"]},
            ]
        )
    )
    (directory / "dms.json").write_text(
        json.dumps(
            [
                {"id": "D1", "members": ["U3", "U3", "U1"]},
            ]
        )
    )
    compare_conversation_plan(directory)


def compare_activity(directory: Path) -> None:
    now = 10_000_000
    boundary = now - 60 * 24 * 60 * 60
    recent = now - 3
    day = "2024-12-02.json"
    sharing = directory / "sharing"
    sharing.mkdir(parents=True)
    messages = [
        *[{"ts": boundary, "user": "ten"} for _ in range(10)],
        *[{"ts": boundary, "user": "eleven"} for _ in range(11)],
        {"ts": str(recent), "user": "recent"},
        {"ts": recent, "user": None, "file": {"user": "hidden"}},
        {"ts": recent, "user": "U00"},
        {"ts": recent, "mimetype": "application/vnd.slack-docs", "user": "ignored"},
        {"ts": recent, "file": {"user": "file"}},
        {"ts": recent, "file": {}, "bot_id": "bot"},
        {"ts": recent, "user": "active-alias"},
        {"ts": boundary, "user": "exact-cutoff"},
    ]
    (sharing / day).write_text(json.dumps(messages))
    users = {
        "ten": 1,
        "eleven": 2,
        "recent": 3,
        "hidden": 4,
        "U00": 5,
        "ignored": 6,
        "file": 7,
        "bot": 8,
        "active-alias": 9,
        "inactive-alias": 9,
        "exact-cutoff": 10,
    }
    assert native_slack_idle_ids(str(directory), {day: ["sharing"]}, list(users), users, now) == {
        1,
        4,
        5,
        6,
        9,
        10,
    }
    assert (
        native_slack_idle_ids(
            str(directory), {"missing.json": ["sharing"]}, list(users), users, now
        )
        is None
    )


def compare_profile_plan() -> None:
    def account(name: str, email: str, **values: object) -> tuple[dict[str, object], str]:
        return ({"name": name, "is_mirror_dummy": False, "profile": {}, **values}, email)

    plan = native_slack_profile_plan(
        [
            account("member", "Zoe@Example.Test", deleted=False, real_name=None, tz="UTC"),
            account("duplicate", "zoe@example.test", deleted=True),
            account(
                "owner",
                "owner@example.test",
                is_primary_owner=True,
                is_admin=True,
                tz="Asia/Tehran",
            ),
            account("admin", "admin@example.test", is_admin=True),
            account("guest", "guest@example.test", is_owner=True, is_ultra_restricted=True),
            account(
                "mirror",
                "mirror@example.test",
                is_mirror_dummy=True,
                profile={"real_name": "کاربر مشترک"},
            ),
            account("SlackBot", "bot@example.test", deleted=True),
        ]
    )
    assert plan is not None
    assert [row["user_id"] for row in plan] == [1, 1, 0, 2, 3, 4, 5]
    assert plan[1]["profile"] is None
    fields = [row["profile"] for row in plan if row["profile"] is not None]
    assert [row["role"] for row in fields] == [400, 100, 200, 600, 400, 400]
    assert [row["active"] for row in fields] == [True, True, True, True, False, False]
    assert [row["full_name"] for row in fields] == [
        "member",
        "owner",
        "admin",
        "guest",
        "کاربر مشترک",
        "SlackBot",
    ]
    assert fields[0]["timezone"] == "America/New_York"
    assert fields[1]["timezone"] == "Asia/Tehran"
    assert [row["bot"] for row in fields] == [False, False, False, False, False, True]
    assert (
        native_slack_profile_plan([account("incomplete", "no-name@example.test", deleted=False)])
        is None
    )


def compare_thread_summary(directory: Path) -> None:
    first = directory / "first"
    second = directory / "second"
    first.mkdir(parents=True)
    second.mkdir()
    early = "2024-12-01.json"
    late = "2024-12-02.json"
    (first / early).write_text(
        json.dumps(
            [
                {"user": "root", "thread_ts": "100", "ts": "100"},
                {"user": "other", "thread_ts": "100", "ts": "102", "subtype": "pinned_item"},
            ]
        )
    )
    (second / early).write_text(
        json.dumps(
            [
                {"user": "reply", "thread_ts": "100", "ts": "100.0"},
                {"user": "older-reply", "thread_ts": "67", "ts": "103"},
            ]
        )
    )
    (first / late).write_text(
        json.dumps(
            [
                {"file": {"user": "file-owner"}, "thread_ts": "100", "ts": "201"},
                {"bot_id": "B2", "thread_ts": "200", "ts": "200"},
                {
                    "user": "commenter",
                    "thread_ts": "200",
                    "ts": "203",
                    "subtype": "thread_broadcast",
                    "root": {"bot_id": "B2"},
                },
                {"user": "someone", "thread_ts": "200", "ts": "204", "parent_user_id": "explicit"},
                {"user": "U00", "thread_ts": "200", "ts": "205"},
            ]
        )
    )
    parents = {"67": "already-known"}
    result = native_slack_thread_summary(
        str(directory), {late: ["first"], early: ["first", "second"]}, parents
    )
    assert result == (
        {"100-root": 2, "67-already-known": 1, "200-B2": 1, "200-explicit": 1},
        {"67": "already-known", "100": "root", "200": "B2"},
    )
    assert parents == {"67": "already-known"}
    assert native_slack_thread_summary(str(directory), {early: ["second"]}, {}) is None


def compare_message_blocks(binary: Path) -> None:
    message = {
        "text": "raw fallback",
        "blocks": [
            {"type": "header", "text": {"type": "plain_text", "text": "Export"}},
            {
                "type": "section",
                "text": {"type": "mrkdwn", "text": " Persian: فارسی "},
                "fields": [
                    {"type": "plain_text", "text": "a|b"},
                    {"type": "plain_text", "text": "c\nd"},
                ],
            },
            {
                "type": "context",
                "elements": [
                    {"type": "plain_text", "text": " label "},
                    {
                        "type": "image",
                        "alt_text": "photo",
                        "image_url": "https://img.example.test/photo.png",
                    },
                ],
            },
            {"type": "rich_text"},
            {"type": "divider"},
        ],
    }
    result = subprocess.run(
        [binary, "render-slack-blocks"],
        input=json.dumps(message),
        check=True,
        capture_output=True,
        text=True,
    )
    assert json.loads(result.stdout) == [
        "## Export",
        "Persian: فارسی\n\n| | |\n|-|-|\n| a b | c d |",
        "label\n\n[photo](https://img.example.test/photo.png)",
        "raw fallback",
    ]
    message["blocks"] = [
        {"type": "image", "alt_text": "invalid", "image_url": "https://123/picture"}
    ]
    rejected = subprocess.run(
        [binary, "render-slack-blocks"],
        input=json.dumps(message),
        check=False,
        capture_output=True,
        text=True,
    )
    assert rejected.returncode != 0 and not rejected.stdout


def compare_message_attachments(binary: Path) -> None:
    message = {
        "attachments": [
            {
                "title": "Summary",
                "title_link": "https://notes.example.test/summary",
                "pretext": " Intro ",
                "text": "body",
                "fields": [
                    {"title": "Status", "value": "ready"},
                    {"title": "Tag"},
                    {"value": "only value"},
                ],
                "blocks": [{"type": "rich_text"}, {"type": "divider"}],
                "image_url": "https://notes.example.test/file.png",
                "footer": " Done ",
                "ts": "0.75",
            }
        ]
    }
    result = subprocess.run(
        [binary, "render-slack-attachments"],
        input=json.dumps(message),
        check=True,
        capture_output=True,
        text=True,
    )
    assert json.loads(result.stdout) == [
        (
            "## [Summary](https://notes.example.test/summary)\n\nIntro\n\nbody\n\n"
            "*Status*: ready\n*Tag*\nonly value\n\n----\n\n"
            "[](https://notes.example.test/file.png)\n\nDone\n\n<time:1970-01-01T00:00:00+00:00>"
        )
    ]


def compare_profile_fields() -> None:
    short = "🦉" * 50
    long = "🦉" * 51
    plan = native_slack_profile_fields(
        [
            (
                12,
                {
                    "hidden-key": {"value": ""},
                    "phone": {"value": "+1-555-0100"},
                    "unicode": {"value": short},
                },
            ),
            (
                0,
                {
                    "unicode": {"value": long},
                    "skype": {"value": ""},
                    "hidden-key": {"value": "kept"},
                },
            ),
        ]
    )
    assert plan is not None
    fields, values = plan
    assert fields == [
        {"id": 0, "name": "Slack custom field 1", "field_type": 1},
        {"id": 1, "name": "phone", "field_type": 1},
        {"id": 2, "name": "Slack custom field 3", "field_type": 2},
        {"id": 3, "name": "skype", "field_type": 1},
    ]
    assert values == [
        {"id": 0, "user_profile": 12, "field": 1, "value": "+1-555-0100"},
        {"id": 1, "user_profile": 12, "field": 2, "value": short},
        {"id": 2, "user_profile": 0, "field": 2, "value": long},
        {"id": 3, "user_profile": 0, "field": 0, "value": "kept"},
    ]
    assert native_slack_profile_fields([(0, {"field": {"value": 13}})]) is None


def compare_media_records(directory: Path) -> None:
    entries = {
        "named": "https://emoji.slack-edge.com/image/named.png",
        "alias": "alias:named",
        "remote": "https://other.example.test/remote.png",
        "جشن": "https://EMOJI.SLACK-EDGE.COM/image/party.png",
    }
    assert native_slack_emojis(entries) == [("named", entries["named"]), ("جشن", entries["جشن"])]
    assert native_slack_emojis({"legacy": "//emoji.slack-edge.com/image/legacy.png"}) is None
    nested = directory / "9" / "docs"
    nested.mkdir(parents=True)
    (nested / "available.txt").write_bytes(b"available")
    paths = [
        "9/docs/missing.txt",
        "9/docs/available.txt",
        "9/docs/available.txt",
        "none/absent.bin",
    ]
    assert native_slack_present_uploads(str(directory), paths) == {"9/docs/available.txt"}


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
    compare_message_blocks(binary)
    compare_message_attachments(binary)
    compare_message_text(binary)
    with TemporaryDirectory() as work:
        scratch = Path(work)
        for name in ("test_slack_importer", "test_unicode_slack_importer"):
            compare_archive(binary, FIXTURES / f"{name}.zip", scratch / name)

        with patch.dict("os.environ", {"ZULIP_RUST_SLACK_ARCHIVE_BIN": str(binary)}):
            compare_mixed_conversations(scratch)
            compare_mixed_conversation_plan(scratch / "memberships")
            compare_activity(scratch / "activity")
            compare_profile_plan()
            compare_profile_fields()
            compare_media_records(scratch / "uploads")
            compare_thread_summary(scratch / "thread-summary")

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

"""Use the staged Rust extractor and message reader for Slack imports when configured."""

import json
import logging
import os
import subprocess
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import Any


def _run_native(args: list[str], *, input_data: bytes | None = None) -> bytes | None:
    binary = os.environ.get("ZULIP_RUST_SLACK_ARCHIVE_BIN")
    if not binary:
        return None
    try:
        result = subprocess.run([binary, *args], input=input_data, capture_output=True, check=False)
    except OSError:
        logging.warning("Could not start the staged Slack import utility")
        return None
    return result.stdout if result.returncode == 0 else None


def _native_json_output(args: list[str], payload: object) -> Any | None:
    if not os.environ.get("ZULIP_RUST_SLACK_ARCHIVE_BIN"):
        return None
    try:
        input_data = json.dumps(payload).encode()
    except (TypeError, ValueError):
        return None
    result = _run_native(args, input_data=input_data)
    if result is None:
        return None
    try:
        return json.loads(result)
    except (UnicodeDecodeError, json.JSONDecodeError):
        return None


def native_slack_emojis(entries: dict[str, str]) -> list[tuple[str, str]] | None:
    selected = _native_json_output(["select-slack-emojis"], list(entries.items()))
    if not isinstance(selected, list) or any(
        not isinstance(row, list)
        or len(row) != 2
        or any(not isinstance(value, str) for value in row)
        for row in selected
    ):
        return None
    return [(name, source) for name, source in selected]


def native_slack_present_uploads(directory: str, paths: list[str]) -> set[str] | None:
    present = _native_json_output(["check-slack-uploads", directory], paths)
    if not isinstance(present, list) or any(not isinstance(path, str) for path in present):
        return None
    return set(present)


@contextmanager
def native_slack_archive(source: str) -> Iterator[str | None]:
    if not os.environ.get("ZULIP_RUST_SLACK_ARCHIVE_BIN"):
        yield None
        return

    with TemporaryDirectory(dir=Path(source).absolute().parent, prefix="slack-export-") as scratch:
        extracted = Path(scratch) / "files"
        result = _run_native(["unpack-slack-export", source, str(extracted)])
        yield str(extracted) if result is not None and extracted.is_dir() else None


def native_slack_messages(
    directory: str, filename: str, conversations: list[tuple[str, str]]
) -> list[dict[str, object]] | None:
    entries = [{"name": name, "kind": kind} for name, kind in conversations]
    records = _run_native(
        ["read-slack-export-day", directory, filename], input_data=json.dumps(entries).encode()
    )
    if records is None:
        return None
    try:
        return [json.loads(line) for line in records.splitlines()]
    except (UnicodeDecodeError, json.JSONDecodeError):
        return None


def native_slack_thread_summary(
    directory: str, days: dict[str, list[str]], parents: dict[str, str]
) -> tuple[dict[str, int], dict[str, str]] | None:
    payload = json.dumps(dict(days=days, parents=parents)).encode()
    result = _run_native(["summarize-slack-threads", directory], input_data=payload)
    if result is None:
        return None
    try:
        summary = json.loads(result)
    except (UnicodeDecodeError, json.JSONDecodeError):
        return None
    if not isinstance(summary, dict) or any(
        not isinstance(summary.get(field), dict) for field in ("counts", "parents")
    ):
        return None
    return summary["counts"], summary["parents"]


def native_slack_profile_fields(
    members: list[tuple[int, dict[str, Any]]],
) -> tuple[list[dict[str, Any]], list[dict[str, Any]]] | None:
    payload = [{"user_id": user_id, "fields": list(fields.items())} for user_id, fields in members]
    result = _run_native(["plan-slack-profile-fields"], input_data=json.dumps(payload).encode())
    if result is None:
        return None
    try:
        plan = json.loads(result)
    except (UnicodeDecodeError, json.JSONDecodeError):
        return None
    if not isinstance(plan, dict) or any(
        not isinstance(plan.get(field), list) for field in ("fields", "values")
    ):
        return None
    return plan["fields"], plan["values"]


def native_slack_profile_plan(
    accounts: list[tuple[dict[str, Any], str]],
) -> list[dict[str, Any]] | None:
    payload = [{"user": user, "email_key": email.lower()} for user, email in accounts]
    result = _run_native(["plan-slack-profiles"], input_data=json.dumps(payload).encode())
    if result is None:
        return None
    try:
        plan = json.loads(result)
    except (UnicodeDecodeError, json.JSONDecodeError):
        return None
    if not isinstance(plan, list) or len(plan) != len(accounts):
        return None
    return plan


def native_slack_idle_ids(
    directory: str,
    days: dict[str, list[str]],
    users: list[str],
    mapping: dict[str, int],
    now: float,
) -> set[int] | None:
    payload = json.dumps(dict(days=days, users=users, mapping=mapping, now=now)).encode()
    result = _run_native(["classify-slack-activity", directory], input_data=payload)
    if result is None:
        return None
    try:
        idle = json.loads(result)
    except (UnicodeDecodeError, json.JSONDecodeError):
        return None
    if not isinstance(idle, list) or any(type(user_id) is not int for user_id in idle):
        return None
    return set(idle)


def native_slack_conversation_plan(
    directory: str, users: dict[str, int]
) -> dict[str, list[dict[str, Any]]] | None:
    if not os.environ.get("ZULIP_RUST_SLACK_ARCHIVE_BIN"):
        return None
    result = _run_native(
        ["plan-slack-conversations", directory], input_data=json.dumps(users).encode()
    )
    if result is None:
        return None
    try:
        plan = json.loads(result)
    except (UnicodeDecodeError, json.JSONDecodeError):
        return None
    if type(plan) is not dict or any(
        type(plan.get(table)) is not list
        for table in ("channels", "direct_messages", "subscriptions")
    ):
        return None
    return plan

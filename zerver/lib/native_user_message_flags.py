"""Optional public labels for receipt masks already selected by Django."""

import os
from collections.abc import Iterable
from importlib import import_module
from typing import Any, cast

from zerver.lib.native_backend import load_native_contract
from zerver.lib.user_message import UserMessageLite
from zerver.models import UserMessage
from zerver.models.messages import AbstractUserMessage

try:
    _backend = (
        import_module("_zulip_backend")
        if os.environ.get("ZULIP_RUST_USER_MESSAGE_FLAGS") == "1"
        else None
    )
except ModuleNotFoundError as error:
    if error.name != "_zulip_backend":
        raise
    _backend = None


_fetch_default_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_FETCH_DEFAULT_LABELS", "PREPARED_FETCH_DEFAULT_LABELS_API"
)
_fill_prepared_fetch_default_labels = getattr(
    _fetch_default_backend, "fill_prepared_fetch_default_labels", None
)

_prepared_fetch_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_MESSAGE_FETCH_LABELS", "PREPARED_MESSAGE_FETCH_LABELS_API"
)
_selected_fetch_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SELECTED_MESSAGE_RECEIPTS", "PREPARED_SELECTED_MESSAGE_RECEIPTS_API"
)
_prepared_send_backend = (
    None
    if os.environ.get("ZULIP_RUST_PREPARED_SEND_EVENT_LABELS") == "0"
    else load_native_contract(
        "ZULIP_RUST_PREPARED_SEND_EVENT_LABELS", "PREPARED_SEND_EVENT_LABELS_API"
    )
)
_reference_lite_flags_list = UserMessageLite.flags_list
_reference_flags_list = UserMessage.flags_list
_reference_flags_list_for_flags = UserMessage.flags_list_for_flags


def available(*, prepared_fetch: bool = False) -> bool:
    if _backend is not None or not prepared_fetch:
        return callable(getattr(_backend, "label_user_message_flags", None))
    return callable(getattr(_prepared_fetch_backend, "label_user_message_flags", None)) and (
        _standard_public_flags()
    )


def _standard_public_flags() -> bool:
    return (
        UserMessage.flags_list is _reference_flags_list
        and UserMessage.flags_list_for_flags is _reference_flags_list_for_flags
        and type(UserMessage.ALL_FLAGS) is list
        and type(UserMessage.NON_API_FLAGS) is set
        and UserMessage.NON_API_FLAGS is AbstractUserMessage.NON_API_FLAGS
        and all(type(name) is str for name in UserMessage.ALL_FLAGS)
        and all(type(name) is str for name in UserMessage.NON_API_FLAGS)
    )


def labels_by_id(
    rows: Iterable[tuple[int, int]], *, prepared_fetch: bool = False
) -> dict[int, list[str]] | None:
    if not available(prepared_fetch=prepared_fetch):
        return None
    backend = _prepared_fetch_backend if prepared_fetch and _backend is None else _backend
    native = getattr(backend, "label_user_message_flags", None)
    if not callable(native):
        return None
    return cast("dict[int, list[str]] | None", native(list(rows), _ordered_public_labels()))


def project_selected_fetch_rows(
    rows: list[tuple[Any, ...]],
) -> tuple[list[int], dict[int, list[str]]] | None:
    native = getattr(_selected_fetch_backend, "project_selected_message_receipts", None)
    if not callable(native) or not _standard_public_flags():
        return None
    return cast(
        "tuple[list[int], dict[int, list[str]]] | None", native(rows, _ordered_public_labels())
    )


def fill_fetch_default_labels(
    ids: list[int], flags: dict[int, list[str]], *, historical: bool
) -> None:
    native = _fill_prepared_fetch_default_labels
    if native is not None and native(ids, flags, historical):
        return
    for message_id in ids:
        if message_id not in flags:
            flags[message_id] = ["read", "historical"] if historical else ["read"]


def _ordered_public_labels() -> tuple[str | None, ...]:
    return tuple(
        None if name in UserMessage.NON_API_FLAGS else name for name in UserMessage.ALL_FLAGS
    )


def labels_for_prepared_send(rows: list[UserMessageLite]) -> dict[int, list[str]] | None:
    if _backend is not None:
        return labels_by_id((row.user_profile_id, row.flags) for row in rows)
    native = getattr(_prepared_send_backend, "label_user_message_flags", None)
    if (
        not callable(native)
        or UserMessageLite.flags_list is not _reference_lite_flags_list
        or not _standard_public_flags()
        or type(rows) is not list
        or any(type(row) is not UserMessageLite for row in rows)
    ):
        return None
    pairs = [(row.user_profile_id, row.flags) for row in rows]
    return cast("dict[int, list[str]] | None", native(pairs, _ordered_public_labels()))

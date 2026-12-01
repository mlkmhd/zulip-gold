"""Native formatting for presence data already selected by Django."""

import os
from collections.abc import Callable, Mapping
from datetime import datetime, timezone
from importlib import import_module
from typing import Any, TypeAlias, cast

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract

_modern_backend = load_native_contract(
    "ZULIP_RUST_MODERN_PRESENCE_TIMESTAMPS", "PRESENCE_MODERN_TIMESTAMPS_API"
)
_legacy_display_backend = load_native_contract(
    "ZULIP_RUST_LEGACY_PRESENCE_DISPLAY", "PRESENCE_LEGACY_DISPLAY_API"
)
_single_response_backend = load_native_contract(
    "ZULIP_RUST_SINGLE_PRESENCE_RESPONSE", "PRESENCE_SINGLE_USER_RESPONSE_API"
)
_single_presence_rows_backend = load_native_contract(
    "ZULIP_RUST_SINGLE_PRESENCE_FROM_ROWS", "SINGLE_PRESENCE_FROM_ROWS_API"
)
_build_single_presence_from_rows = getattr(
    _single_presence_rows_backend, "build_single_presence_from_rows", None
)


_rows_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_PRESENCE_ROWS", "PREPARED_PRESENCE_ROWS_API"
)
_realm_snapshot_backend = load_native_contract(
    "ZULIP_RUST_REALM_PRESENCE_SNAPSHOT", "REALM_PRESENCE_SNAPSHOT_API"
)
_format_realm_presence_snapshot = getattr(
    _realm_snapshot_backend, "format_realm_presence_snapshot", None
)
_replay_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_PRESENCE_REPLAY", "PREPARED_PRESENCE_REPLAY_API"
)

_client_events_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_CLIENT_PRESENCE_EVENTS", "PREPARED_CLIENT_PRESENCE_EVENTS_API"
)
_build_prepared_client_presence_events = getattr(
    _client_events_backend, "build_prepared_client_presence_events", None
)

LegacySpec: TypeAlias = tuple[int, str, str]
ClientPresenceEvents: TypeAlias = tuple[dict[str, Any], dict[str, Any], dict[str, Any]]
_DATE_POLICY = (datetime, timezone.utc)


def single_user_from_rows(
    rows: object,
    target_id: int,
    target_email: str,
    spec: LegacySpec,
    offline_threshold: int,
    clock_and_server_time: tuple[Callable[[], int], float],
) -> dict[str, object] | None:
    native = _build_single_presence_from_rows
    if native is None:
        return None
    return cast(
        "dict[str, object] | None",
        native(
            rows,
            target_id,
            target_email,
            _DATE_POLICY,
            spec,
            offline_threshold,
            clock_and_server_time,
        ),
    )


try:
    _backend = (
        import_module("_zulip_backend")
        if os.environ.get("ZULIP_RUST_PRESENCE_FORMAT") == "1"
        else None
    )
except ModuleNotFoundError as error:
    if error.name != "_zulip_backend":
        raise
    _backend = None


def is_enabled() -> bool:
    return _backend is not None


def format_modern_timestamps(active: datetime, connected: datetime) -> dict[str, object] | None:
    native = getattr(_modern_backend, "format_modern_presence_timestamps", None)
    if native is not None:
        return cast(dict[str, object] | None, native(active, connected, _DATE_POLICY))
    return format_information(active, connected)


def legacy_display_enabled() -> bool:
    return _legacy_display_backend is not None or _backend is not None


def format_legacy_display(
    active: datetime, connected: datetime, spec: LegacySpec, *, aggregate: bool = False
) -> dict[str, object] | None:
    native = getattr(_legacy_display_backend, "format_presence_information", None)
    if native is not None:
        return cast(
            dict[str, object] | None, native(active, connected, _DATE_POLICY, spec, aggregate)
        )
    return format_information(active, connected, spec, aggregate=aggregate)


def prepared_rows_enabled() -> bool:
    return _rows_backend is not None or _backend is not None


def format_rows(rows: object, spec: LegacySpec | None) -> dict[str, dict[str, object]] | None:
    backend = _rows_backend or _backend
    native = getattr(backend, "format_presence_rows", None)
    if native is None:
        return None
    return cast(dict[str, dict[str, object]] | None, native(rows, _DATE_POLICY, spec))


def format_rows_and_cursor(
    rows: object, spec: LegacySpec | None, client_cursor: int | None
) -> tuple[dict[str, dict[str, Any]], int] | None:
    native = _format_realm_presence_snapshot
    if native is None:
        return None
    return cast(
        "tuple[dict[str, dict[str, Any]], int] | None",
        native(rows, _DATE_POLICY, spec, client_cursor),
    )


def format_information(
    active: datetime,
    connected: datetime,
    spec: LegacySpec | None = None,
    *,
    aggregate: bool = False,
) -> dict[str, object] | None:
    native = getattr(_backend, "format_presence_information", None)
    if native is None:
        return None
    return cast(
        dict[str, object] | None,
        native(active, connected, _DATE_POLICY, spec, aggregate),
    )


def single_response_enabled() -> bool:
    return _single_response_backend is not None or _backend is not None


def finish_single_user(
    modern: object, legacy: object, duration: int, offline_threshold: int
) -> dict[str, object] | None:
    backend = _single_response_backend or _backend
    native = getattr(backend, "finish_single_user_presence", None)
    if native is None:
        return None
    return cast(dict[str, object] | None, native(modern, legacy, duration, offline_threshold))


_build_prepared_single_presence_response = getattr(
    _single_response_backend, "build_prepared_single_presence_response", None
)


def single_user_http_response(
    presence: dict[str, object], server_timestamp: float
) -> dict[str, object]:
    if callable(_build_prepared_single_presence_response):
        return cast(
            dict[str, object], _build_prepared_single_presence_response(presence, server_timestamp)
        )
    return {"presence": presence, "server_timestamp": server_timestamp}


def build_client_events(event: Mapping[str, Any]) -> ClientPresenceEvents | None:
    if type(event) is dict and callable(_build_prepared_client_presence_events):
        return cast(ClientPresenceEvents, _build_prepared_client_presence_events(event))
    return None


def replay_presence_event(
    state: dict[str, object],
    event: dict[str, object],
    slim: bool,
    simplified: bool,
    lookup: Callable[..., object],
) -> bool:
    native = getattr(_replay_backend, "apply_prepared_presence_event", None)
    if not callable(native) or not (
        is_exact_runtime_type(slim, bool) and is_exact_runtime_type(simplified, bool)
    ):
        return False
    return cast(bool, native(state, event, slim, simplified, lookup))

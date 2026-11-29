"""Native shaping of settings and catalogs provided by Django."""

import os
from collections.abc import Callable, Mapping
from importlib import import_module
from typing import cast

from zerver.lib.native_backend import load_native_contract

try:
    _backend = (
        import_module("_zulip_backend")
        if os.environ.get("ZULIP_RUST_SETTINGS_PAYLOAD") == "1"
        else None
    )
except ModuleNotFoundError as error:
    if error.name != "_zulip_backend":
        raise
    _backend = None


_catalog_backend = load_native_contract("ZULIP_RUST_SETTINGS_CATALOGS", "SETTINGS_CATALOGS_API")


_snapshot_backend = load_native_contract("ZULIP_RUST_SETTINGS_SNAPSHOT", "SETTINGS_SNAPSHOT_API")

_registration_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_REGISTRATION_SETTINGS", "PREPARED_REGISTRATION_SETTINGS_API"
)

_replay_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SETTINGS_REPLAY", "PREPARED_SETTINGS_REPLAY_API"
)


def snapshot_properties(source: object, schema: Mapping[str, object]) -> dict[str, object]:
    backend = _backend
    if backend is None and _snapshot_backend is not None:
        from zerver.models import RealmUserDefault, UserProfile

        # Custom mappings or getters may change their schema while iterating.
        if (type(source) is UserProfile and schema is UserProfile.property_types) or (
            type(source) is RealmUserDefault and schema is RealmUserDefault.property_types
        ):
            backend = _snapshot_backend
    native = getattr(backend, "snapshot_settings_properties", None)
    if native is not None:
        result = cast("dict[str, object] | None", native(source, schema))
        if result is not None:
            return result
    return {name: getattr(source, name) for name in schema}


def append_registration_settings(
    payload: dict[str, object],
    *,
    emoji_choices: Callable[[], object],
    sounds: Callable[[], object],
    read_policy: Callable[[], object],
    timezone: Callable[[], str] | None = None,
) -> None:
    native = getattr(_registration_backend, "append_prepared_registration_settings", None)
    if callable(native) and native(payload, emoji_choices, timezone, sounds, read_policy):
        return
    payload["emojiset_choices"] = emoji_choices()
    if timezone is not None:
        payload["timezone"] = timezone()
    payload["available_notification_sounds"] = sounds()
    payload["resolved_topic_notice_auto_read_policy"] = read_policy()


def format_emoji_choices(choices: object) -> list[dict[str, str]] | None:
    backend = _catalog_backend if _catalog_backend is not None else _backend
    native = getattr(backend, "format_settings_emoji_choices", None)
    if native is None:
        return None
    return cast("list[dict[str, str]] | None", native(choices))


def format_notification_sounds(filenames: list[str]) -> list[str] | None:
    backend = _catalog_backend if _catalog_backend is not None else _backend
    native = getattr(backend, "format_settings_notification_sounds", None)
    if native is None:
        return None
    return cast("list[str] | None", native(filenames))


def replay_settings_event(
    state: dict[str, object], event: dict[str, object], personal_schema: Mapping[str, object]
) -> bool:
    native = getattr(_replay_backend, "replay_prepared_settings_event", None)
    if not callable(native):
        return False
    return cast(bool, native(state, event, personal_schema))

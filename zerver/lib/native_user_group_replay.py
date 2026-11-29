"""Replay metadata only for group snapshots already selected by Django."""

from typing import cast

from zerver.lib.native_backend import load_native_contract

_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_USER_GROUP_REPLAY", "PREPARED_USER_GROUP_REPLAY_API"
)


def apply(state: dict[str, object], event: dict[str, object]) -> bool:
    native = getattr(_backend, "apply_prepared_user_group_event", None)
    if not callable(native) or type(state) is not dict or type(event) is not dict:
        return False
    return cast(bool, native(state.get("realm_user_groups"), event))

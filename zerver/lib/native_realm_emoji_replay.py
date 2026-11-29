"""Reconcile only the organization emoji map already selected by Django."""

from collections.abc import Mapping

from zerver.lib.native_backend import load_native_contract

_backend = load_native_contract("ZULIP_RUST_REALM_EMOJI_REPLAY", "REALM_EMOJI_REPLAY_API")


def apply(
    state: dict[str, object], event: dict[str, object], model_fields: Mapping[str, object]
) -> bool:
    native = getattr(_backend, "replay_realm_emoji_event", None)
    if not callable(native) or type(state) is not dict or type(event) is not dict:
        return False
    entries = state.get("realm_emoji")
    updated = native(entries, event, model_fields)
    if updated is None:
        return False
    if updated is not entries:
        state["realm_emoji"] = updated
    return True

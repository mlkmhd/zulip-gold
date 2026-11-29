"""Use only the starred-message list already selected by Django."""

from zerver.lib.native_backend import load_native_contract

_backend = load_native_contract("ZULIP_RUST_STARRED_MESSAGE_REPLAY", "STARRED_MESSAGE_REPLAY_API")


def apply(state: dict[str, object], event: dict[str, object]) -> bool:
    native = getattr(_backend, "replay_starred_message_event", None)
    if not callable(native) or type(state) is not dict or type(event) is not dict:
        return False
    selected = state.get("starred_messages")
    updated = native(selected, event.get("op"), event.get("messages"))
    if updated is None:
        return False
    if updated is not selected:
        state["starred_messages"] = updated
    return True

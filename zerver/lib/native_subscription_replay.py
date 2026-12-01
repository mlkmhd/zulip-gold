"""Partition only the subscription rows already selected by Django."""

from typing import cast

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract

_backend = load_native_contract(
    "ZULIP_RUST_SUBSCRIPTION_REMOVAL_PARTITION", "SUBSCRIPTION_REMOVAL_PARTITION_API"
)


def partition(
    state: dict[str, object], removed_ids: set[int], include_subscribers: bool, actor: object
) -> tuple[list[dict[str, object]], list[dict[str, object]]] | None:
    native = getattr(_backend, "partition_prepared_removed_subscriptions", None)
    if (
        not callable(native)
        or type(state) is not dict
        or not is_exact_runtime_type(include_subscribers, bool)
        # A custom target could mutate the selected rows during +=.
        or type(state.get("unsubscribed")) is not list
    ):
        return None
    if include_subscribers:
        from zerver.models import UserProfile

        if type(actor) is not UserProfile or not is_exact_runtime_type(actor.id, int):
            return None
    return cast(
        tuple[list[dict[str, object]], list[dict[str, object]]] | None,
        native(state.get("subscriptions"), removed_ids, include_subscribers),
    )


_addition_backend = load_native_contract(
    "ZULIP_RUST_SUBSCRIPTION_ADDITION_PARTITION", "SUBSCRIPTION_ADDITION_PARTITION_API"
)


def partition_addition(
    state: dict[str, object], event: dict[str, object]
) -> tuple[list[dict[str, object]], set[int]] | None:
    native = getattr(_addition_backend, "partition_prepared_added_subscriptions", None)
    if not callable(native):
        return None
    return cast(
        "tuple[list[dict[str, object]], set[int]] | None",
        native(state, event),
    )


def without_added(
    rows: list[dict[str, object]], added_ids: set[int], *, prepared: bool
) -> list[dict[str, object]]:
    native = getattr(_addition_backend, "without_prepared_added_subscriptions", None)
    if prepared and callable(native):
        remaining = cast("list[dict[str, object]] | None", native(rows, added_ids))
        if remaining is not None:
            return remaining
    return [row for row in rows if row["stream_id"] not in added_ids]


_peer_backend = load_native_contract(
    "ZULIP_RUST_SUBSCRIPTION_PEER_REPLAY", "SUBSCRIPTION_PEER_REPLAY_API"
)


def replay_peers(state: dict[str, object], event: dict[str, object], *, add: bool) -> bool:
    native = getattr(_peer_backend, "replay_prepared_subscription_peers", None)
    return callable(native) and native(state, event, add) is True


_update_backend = load_native_contract(
    "ZULIP_RUST_SUBSCRIPTION_UPDATE_REPLAY", "SUBSCRIPTION_UPDATE_REPLAY_API"
)


def replay_update(state: dict[str, object], event: dict[str, object]) -> bool:
    native = getattr(_update_backend, "replay_prepared_subscription_update", None)
    return callable(native) and native(state, event) is True

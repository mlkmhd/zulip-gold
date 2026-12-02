"""Native projection of group and membership rows already selected by Django."""

from __future__ import annotations

import os
from collections.abc import Callable, Iterable
from importlib import import_module
from typing import TYPE_CHECKING, cast

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract

if TYPE_CHECKING:
    from datetime import datetime

    from zerver.lib.types import UserGroupMembersData, UserGroupMembersDict
    from zerver.lib.user_groups import UserGroupDict
    from zerver.models import NamedUserGroup

try:
    _backend = (
        import_module("_zulip_backend")
        if os.environ.get("ZULIP_RUST_GROUP_PAYLOAD") == "1"
        else None
    )
except ModuleNotFoundError as error:
    if error.name != "_zulip_backend":
        raise
    _backend = None

_roster_replay_backend = load_native_contract(
    "ZULIP_RUST_GROUP_ROSTER_REPLAY", "GROUP_ROSTER_REPLAY_API"
)
_membership_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_GROUP_MEMBERSHIP", "PREPARED_GROUP_MEMBERSHIP_API"
)

_anonymous_model_backend = (
    load_native_contract("ZULIP_RUST_GROUP_PAYLOAD", "PREPARED_ANONYMOUS_GROUP_MODELS_API")
    if os.environ.get("ZULIP_RUST_GROUP_PAYLOAD") != "0"
    else None
)

_payload_backend = (
    load_native_contract("ZULIP_RUST_GROUP_PAYLOAD", "PREPARED_REALM_GROUP_PAYLOAD_API")
    if os.environ.get("ZULIP_RUST_GROUP_PAYLOAD") != "0"
    else None
)


def append_roster_ids(selected: object, incoming: object) -> bool:
    if _roster_replay_backend is None:
        return False
    native = getattr(_roster_replay_backend, "append_and_sort_register_group_ids", None)
    return callable(native) and cast(bool, native(selected, incoming))


def subtract_roster_ids(selected: object, incoming: object) -> list[int] | None:
    if _roster_replay_backend is None:
        return None
    native = getattr(_roster_replay_backend, "subtract_register_group_ids", None)
    return cast("list[int] | None", native(selected, incoming)) if callable(native) else None


def membership_available(*, prepared: bool = False) -> bool:
    backend = _membership_backend if prepared else _backend
    return callable(getattr(backend, "assemble_group_membership", None))


def projected_membership_available() -> bool:
    return callable(getattr(_membership_backend, "assemble_projected_group_membership", None))


def assemble_membership(
    groups: list[int],
    rows: Iterable[tuple[str, int, int]],
    members_model: type[UserGroupMembersData],
    *,
    prepared: bool = False,
) -> dict[int, UserGroupMembersData] | None:
    backend = _membership_backend if prepared else _backend
    if prepared:
        projected = getattr(backend, "assemble_projected_group_membership", None)
        if callable(projected):
            return cast(
                "dict[int, UserGroupMembersData] | None", projected(groups, rows, members_model)
            )
    native = getattr(backend, "assemble_group_membership", None)
    if native is None:
        return None
    return cast("dict[int, UserGroupMembersData] | None", native(groups, rows, members_model))


def assemble_group_payload(
    selected: list[NamedUserGroup],
    named_ids: set[int],
    by_id: dict[int, UserGroupMembersData],
    anonymous_ids: set[int],
    timestamp: Callable[[datetime], int],
) -> tuple[list[UserGroupDict], dict[int, str], dict[int, UserGroupMembersDict]] | None:
    backend = _backend
    if backend is None and _payload_backend is not None:
        from zerver.lib.types import UserGroupMembersData
        from zerver.models import NamedUserGroup

        fields = getattr(_payload_backend, "realm_group_payload_permission_fields", None)
        if (
            callable(fields)
            and tuple(fields()) == tuple(NamedUserGroup.GROUP_PERMISSION_SETTINGS)
            and all(is_exact_runtime_type(group, NamedUserGroup) for group in selected)
            and all(
                is_exact_runtime_type(members, UserGroupMembersData) for members in by_id.values()
            )
        ):
            backend = _payload_backend

    native = getattr(backend, "assemble_realm_group_payload", None)
    if native is None:
        return None
    return cast(
        "tuple[list[UserGroupDict], dict[int, str], dict[int, UserGroupMembersDict]] | None",
        native(selected, named_ids, by_id, anonymous_ids, timestamp),
    )


def materialize_anonymous_models(
    selected: dict[int, UserGroupMembersDict], model: type[UserGroupMembersData]
) -> dict[int, UserGroupMembersData] | None:
    from zerver.lib.types import UserGroupMembersData

    native = getattr(_anonymous_model_backend, "materialize_prepared_anonymous_group_models", None)
    if model is not UserGroupMembersData or not callable(native):
        return None
    return cast("dict[int, UserGroupMembersData] | None", native(selected, model))

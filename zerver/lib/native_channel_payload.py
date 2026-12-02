"""Opt-in channel subscription and activity shaping for rows selected by Django."""

from __future__ import annotations

import os
import sys
from collections.abc import Callable, Iterable, Sequence
from importlib import import_module
from types import ModuleType
from typing import TYPE_CHECKING, TypeAlias, cast

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract

if TYPE_CHECKING:
    from datetime import datetime

    from zerver.lib.event_types import RemoveSub, SingleSubscription
    from zerver.lib.stream_subscription import SubInfo
    from zerver.lib.types import (
        APIStreamDict,
        NeverSubscribedStreamDict,
        RawStreamDict,
        RawSubscriptionDict,
        SubscriptionStreamDict,
        UserGroupMembersData,
    )
    from zerver.models import Realm, RealmAuditLog, Stream, Subscription, UserProfile
    from zerver.models.realm_audit_logs import AuditLogEventType

    class _SubscriptionChannelRow(RawStreamDict):
        recipient_id: int


OwnSubscriptionInput: TypeAlias = tuple["RawSubscriptionDict", "APIStreamDict", int | None]


def _load_backend(flag: str) -> ModuleType | None:
    if os.environ.get(flag) != "1":
        return None
    try:
        return import_module("_zulip_backend")
    except ModuleNotFoundError as error:
        if error.name != "_zulip_backend":
            raise
        return None


_backend = _load_backend("ZULIP_RUST_CHANNEL_PAYLOAD")
_subscription_backend = (
    load_native_contract("ZULIP_RUST_CHANNEL_PAYLOAD", "PREPARED_CHANNEL_SUBSCRIPTION_API")
    if os.environ.get("ZULIP_RUST_CHANNEL_PAYLOAD") != "0"
    else None
)
_own_backend = _load_backend("ZULIP_RUST_OWN_SUBSCRIPTIONS")
_prepared_own_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_OWN_SUBSCRIPTIONS", "PREPARED_OWN_SUBSCRIPTIONS_API"
)
_traffic_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_CHANNEL_TRAFFIC", "PREPARED_CHANNEL_TRAFFIC_API"
)

_never_subscribed_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_NEVER_SUBSCRIBED_CHANNEL", "PREPARED_NEVER_SUBSCRIBED_CHANNEL_API"
)

_channel_api_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_CHANNEL_API_ROW", "PREPARED_CHANNEL_API_ROW_API"
)

_spectator_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SPECTATOR_CHANNEL_ROW", "PREPARED_SPECTATOR_CHANNEL_ROW_API"
)

_model_stream_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_MODEL_STREAM_ROW", "PREPARED_MODEL_STREAM_ROW_API"
)


_channel_indexes_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SUBSCRIPTION_CHANNEL_INDEXES", "PREPARED_SUBSCRIPTION_CHANNEL_INDEXES_API"
)
_build_prepared_subscription_channel_indexes = getattr(
    _channel_indexes_backend, "build_prepared_subscription_channel_indexes", None
)
_build_projected_subscription_channel_indexes = getattr(
    _channel_indexes_backend, "build_projected_subscription_channel_indexes", None
)


def _is_exact_queryset(value: object) -> bool:
    # Plain row shaping also runs in a standalone parity environment without Django.
    # A real QuerySet necessarily already loaded its defining module.
    query = sys.modules.get("django.db.models.query")
    return query is not None and type(value) is getattr(query, "QuerySet", None)


def build_subscription_channel_indexes(
    rows: Iterable[_SubscriptionChannelRow],
) -> tuple[dict[int, int], dict[int, RawStreamDict]]:
    projected = _build_projected_subscription_channel_indexes
    native = _build_prepared_subscription_channel_indexes
    prepared = None
    if projected is not None and _is_exact_queryset(rows):
        # Ordinary QuerySet iteration keeps the same dicts available to the
        # caller and to the Python fallback, without a second SQL query.
        prepared = projected(rows)
    elif native is not None:
        rows = list(rows)
        prepared = native(rows)
    if prepared is not None:
        return cast("tuple[dict[int, int], dict[int, RawStreamDict]]", prepared)
    return (
        {stream["recipient_id"]: stream["id"] for stream in rows},
        {stream["id"]: stream for stream in rows},
    )


_subscription_row_selection_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SUBSCRIPTION_ROW_SELECTION", "PREPARED_SUBSCRIPTION_ROW_SELECTION_API"
)
_resolve_prepared_subscription_rows = getattr(
    _subscription_row_selection_backend, "resolve_prepared_subscription_rows", None
)
_resolve_projected_subscription_rows = getattr(
    _subscription_row_selection_backend, "resolve_projected_subscription_rows", None
)


def resolve_subscription_rows(
    rows: Iterable[RawSubscriptionDict], recipients: dict[int, int], *, collect_active: bool
) -> tuple[list[tuple[RawSubscriptionDict, int]], set[int], set[int]]:
    projected = _resolve_projected_subscription_rows
    native = _resolve_prepared_subscription_rows
    prepared = None
    if projected is not None and _is_exact_queryset(rows):
        prepared = projected(rows, recipients, collect_active)
    elif native is not None:
        rows = list(rows)
        prepared = native(rows, recipients, collect_active)
    if prepared is not None:
        return cast("tuple[list[tuple[RawSubscriptionDict, int]], set[int], set[int]]", prepared)
    resolved = [
        (row, recipients[row["recipient_id"]])
        for row in rows
        if recipients.get(row["recipient_id"])
    ]
    return (
        resolved,
        {stream_id for _, stream_id in resolved},
        {stream_id for row, stream_id in resolved if row["active"]} if collect_active else set(),
    )


_subscription_order_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SUBSCRIPTION_ORDER", "PREPARED_SUBSCRIPTION_ORDER_API"
)
_order_prepared_subscription_lists = getattr(
    _subscription_order_backend, "order_prepared_subscription_lists", None
)


def order_subscription_lists(
    active: list[SubscriptionStreamDict],
    former: list[SubscriptionStreamDict],
    never: list[NeverSubscribedStreamDict],
    *,
    order_active: bool,
) -> None:
    native = _order_prepared_subscription_lists
    if native is not None and native(active, former, never, order_active) is True:
        return
    if order_active:
        active.sort(key=lambda row: row["name"])
    former.sort(key=lambda row: row["name"])
    never.sort(key=lambda row: row["name"])


_subscription_setting_write_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SUBSCRIPTION_SETTING_WRITE", "PREPARED_SUBSCRIPTION_SETTING_WRITE_API"
)
_prepare_subscription_setting_write = getattr(
    _subscription_setting_write_backend, "prepare_subscription_setting_write", None
)


def prepare_subscription_setting_write(
    field: str, value: object
) -> tuple[str, bool | str, list[tuple[str, bool | str]]] | None:
    native = _prepare_subscription_setting_write
    if native is None:
        return None
    return cast("tuple[str, bool | str, list[tuple[str, bool | str]]] | None", native(field, value))


_subscription_add_event_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SUBSCRIPTION_ADD_EVENT", "PREPARED_SUBSCRIPTION_ADD_EVENT_API"
)
_build_subscription_add_event_row = getattr(
    _subscription_add_event_backend, "build_prepared_subscription_add_event_row", None
)


def build_subscription_add_event_row(
    subscription: Subscription,
    stream: APIStreamDict,
    roster: list[int],
    model: Callable[..., SingleSubscription],
) -> SingleSubscription | None:
    native = _build_subscription_add_event_row
    if native is None:
        return None

    from zerver.models import Subscription

    if type(subscription) is not Subscription:
        return None
    return cast("SingleSubscription | None", native(subscription, stream, roster, model))


_subscription_remove_event_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SUBSCRIPTION_REMOVE_EVENT", "PREPARED_SUBSCRIPTION_REMOVE_EVENT_API"
)


def index_removed_subscriptions(
    rows: list[tuple[UserProfile, Stream]],
) -> tuple[dict[int, set[int]], dict[int, list[Stream]]] | None:
    native = getattr(
        _subscription_remove_event_backend, "index_prepared_removed_subscriptions", None
    )
    if not callable(native):
        return None

    from zerver.models import Stream, UserProfile

    return cast(
        "tuple[dict[int, set[int]], dict[int, list[Stream]]] | None",
        native(rows, UserProfile, Stream),
    )


def build_subscription_remove_event_rows(
    streams: Iterable[Stream], model: Callable[..., RemoveSub]
) -> list[RemoveSub] | None:
    native = getattr(
        _subscription_remove_event_backend, "build_prepared_subscription_remove_event_rows", None
    )
    if not callable(native) or type(streams) is not list:
        return None

    from zerver.models import Stream

    return cast("list[RemoveSub] | None", native(streams, Stream, model))


_subscription_audit_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SUBSCRIPTION_AUDIT", "PREPARED_SUBSCRIPTION_AUDIT_API"
)
_build_subscription_audit_rows = getattr(
    _subscription_audit_backend, "build_prepared_subscription_audit_rows", None
)


def build_subscription_audit_rows(
    model: type[RealmAuditLog],
    batches: list[tuple[AuditLogEventType, list[SubInfo]]],
    realm: Realm | None,
    actor: UserProfile | None,
    event_time: datetime,
    last_message: int,
) -> list[RealmAuditLog] | None:
    native = _build_subscription_audit_rows
    if native is None:
        return None

    from zerver.lib.stream_subscription import SubInfo

    return cast(
        "list[RealmAuditLog] | None",
        native(model, SubInfo, batches, realm, actor, event_time, last_message),
    )


_subscriber_rows_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SUBSCRIBER_ROWS", "PREPARED_SUBSCRIBER_ROWS_API"
)
_group_prepared_subscriber_rows = getattr(
    _subscriber_rows_backend, "group_prepared_subscriber_rows", None
)


def group_subscriber_rows(
    rows: list[tuple[int, int]], recipients: dict[int, int]
) -> dict[int, list[int]] | None:
    native = _group_prepared_subscriber_rows
    if native is None or type(rows) is not list or type(recipients) is not dict:
        return None
    return cast("dict[int, list[int]] | None", native(rows, recipients))


_roster_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SUBSCRIPTION_ROSTERS", "PREPARED_SUBSCRIPTION_ROSTERS_API"
)
_attach_prepared_subscription_rosters = getattr(
    _roster_backend, "attach_prepared_subscription_rosters", None
)


def attach_subscription_rosters(
    rows: Sequence[SubscriptionStreamDict | NeverSubscribedStreamDict],
    rosters: dict[int, list[int]],
    partial_ids: list[int],
) -> bool:
    native = _attach_prepared_subscription_rosters
    return (
        native is not None
        and type(rows) is list
        and type(rosters) is dict
        and type(partial_ids) is list
        and native(rows, rosters, partial_ids) is True
    )


def own_subscriptions_available(*, prepared: bool = False) -> bool:
    backend = _prepared_own_backend if prepared and _own_backend is None else _own_backend
    return callable(getattr(backend, "assemble_own_subscription_batch", None))


def own_subscriptions_response(
    rows: list[SubscriptionStreamDict],
) -> dict[str, list[SubscriptionStreamDict]]:
    native = getattr(_prepared_own_backend, "build_prepared_own_subscriptions_response", None)
    if callable(native):
        return native(rows)
    return {"subscriptions": rows}


def assemble_own_subscriptions(
    rows: list[OwnSubscriptionInput],
    *,
    partial: bool,
    threshold: int | None,
    prepared: bool = False,
) -> tuple[list[SubscriptionStreamDict], list[int]] | None:
    backend = _prepared_own_backend if prepared and _own_backend is None else _own_backend
    native = getattr(backend, "assemble_own_subscription_batch", None)
    if native is None:
        return None
    return cast(
        "tuple[list[SubscriptionStreamDict], list[int]] | None",
        native(rows, partial, threshold),
    )


def assemble_subscription(
    subscription: RawSubscriptionDict, stream: APIStreamDict
) -> SubscriptionStreamDict | None:
    backend = _subscription_backend if _backend is None else _backend
    native = getattr(backend, "assemble_channel_subscription", None)
    if native is None:
        return None
    return cast("SubscriptionStreamDict | None", native(subscription, stream))


def average_weekly_traffic(
    age_days: int, count: int, *, prepared: bool = False
) -> tuple[int | None] | None:
    backend = _traffic_backend if prepared and _backend is None else _backend
    native = getattr(backend, "calculate_weekly_channel_traffic", None)
    if native is None:
        return None
    return cast("tuple[int | None] | None", native(age_days, count))


def assemble_never_subscribed(
    raw: RawStreamDict,
    recent_traffic: dict[int, int] | None,
    anonymous_membership: dict[int, UserGroupMembersData],
    admins_policy: int,
    callbacks: tuple[Callable[..., object], ...],
) -> NeverSubscribedStreamDict | None:
    native = getattr(_never_subscribed_backend, "assemble_prepared_never_subscribed_channel", None)
    if not callable(native):
        return None
    return cast(
        "NeverSubscribedStreamDict | None",
        native(raw, recent_traffic, anonymous_membership, admins_policy, callbacks),
    )


def assemble_channel_api_row(
    raw: RawStreamDict,
    recent_traffic: dict[int, int] | None,
    anonymous_membership: dict[int, UserGroupMembersData],
    admins_policy: int,
    callbacks: tuple[Callable[..., object], ...],
) -> APIStreamDict | None:
    native = getattr(_channel_api_backend, "assemble_prepared_channel_api_row", None)
    if not callable(native):
        return None
    return cast(
        "APIStreamDict | None",
        native(raw, recent_traffic, anonymous_membership, admins_policy, callbacks),
    )


def assemble_spectator_row(
    stream: Stream,
    anonymous_membership: dict[int, UserGroupMembersData],
    admins_policy: int,
    callbacks: tuple[Callable[..., object], ...],
) -> SubscriptionStreamDict | None:
    from zerver.models import Stream

    native = getattr(_spectator_backend, "assemble_prepared_spectator_channel_row", None)
    if not callable(native) or not is_exact_runtime_type(stream, Stream):
        return None
    return cast(
        "SubscriptionStreamDict | None",
        native(stream, anonymous_membership, admins_policy, callbacks),
    )


def assemble_model_stream_row(
    stream: Stream,
    recent_traffic: dict[int, int] | None,
    anonymous_membership: dict[int, UserGroupMembersData] | None,
    admins_policy: int,
    callbacks: tuple[Callable[..., object], ...],
) -> APIStreamDict | None:
    from zerver.models import Stream

    native = getattr(_model_stream_backend, "assemble_prepared_model_stream_row", None)
    if not callable(native) or not is_exact_runtime_type(stream, Stream):
        return None
    return cast(
        "APIStreamDict | None",
        native(stream, recent_traffic, anonymous_membership, admins_policy, callbacks),
    )

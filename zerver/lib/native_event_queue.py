"""Native operations for Tornado event queues and recipient selection."""

import os
from collections import deque
from collections.abc import Callable, Collection, Iterable, Mapping
from collections.abc import Set as AbstractSet
from dataclasses import dataclass
from importlib import import_module
from typing import TYPE_CHECKING, Any, Literal, Protocol, TypeVar, cast

from zerver.lib.native_backend import load_native_contract

if TYPE_CHECKING:
    from zerver.tornado.event_queue import ClientDescriptor, ClientInfo

_fanout_backend = (
    load_native_contract("ZULIP_RUST_EVENT_FANOUT", "EVENT_FANOUT_API")
    if os.environ.get("ZULIP_RUST_EVENT_FANOUT") == "1"
    else None
)
_select_event_recipients = getattr(_fanout_backend, "select_event_recipients", None)
_select_message_recipients = getattr(_fanout_backend, "select_message_recipients", None)
_compile_event_narrow = getattr(_fanout_backend, "compile_event_narrow", None)
_plan_event_notification_triggers = getattr(
    _fanout_backend, "plan_event_notification_triggers", None
)


def plan_event_notification_triggers(
    data: object,
    acting_user_id: int,
    idle: bool,
    push_rules: tuple[tuple[str, str], ...],
    email_rules: tuple[tuple[str, str], ...],
) -> tuple[str | None, str | None] | None:
    if _plan_event_notification_triggers is None:
        return None
    return cast(
        tuple[str | None, str | None] | None,
        _plan_event_notification_triggers(data, acting_user_id, idle, push_rules, email_rules),
    )


class EventNarrow(Protocol):
    def matches(self, message: dict[str, Any], flags: list[str], /) -> bool | None: ...


def compile_event_narrow(terms: list[tuple[str, str]], resolved_prefix: str) -> EventNarrow | None:
    if _compile_event_narrow is None:
        return None
    return cast(EventNarrow | None, _compile_event_narrow(terms, resolved_prefix))


def select_event_recipients(
    event: Mapping[str, Any],
    users: Iterable[int],
    user_clients: dict[int, list["ClientDescriptor"]],
    descriptor_type: "type[ClientDescriptor]",
) -> list["ClientDescriptor"] | None:
    if _select_event_recipients is not None and type(users) is list and type(user_clients) is dict:
        return cast(
            "list[ClientDescriptor] | None",
            _select_event_recipients(event, users, user_clients, descriptor_type),
        )
    return None


def select_message_recipients(
    event: Mapping[str, Any],
    users: Iterable[Mapping[str, Any]],
    user_clients: dict[int, list["ClientDescriptor"]],
    all_stream_clients: dict[int, list["ClientDescriptor"]],
    descriptor_type: "type[ClientDescriptor]",
) -> dict[str, "ClientInfo"] | None:
    if (
        _select_message_recipients is not None
        and type(users) is list
        and type(user_clients) is dict
        and type(all_stream_clients) is dict
    ):
        return cast(
            "dict[str, ClientInfo] | None",
            _select_message_recipients(
                event, users, user_clients, all_stream_clients, descriptor_type
            ),
        )
    return None


_legacy_requested = os.environ.get("ZULIP_RUST_EVENT_QUEUE") == "1"
_classification_backend = (
    None
    if _legacy_requested or os.environ.get("ZULIP_RUST_PREPARED_EVENT_CLASSIFICATION") == "0"
    else load_native_contract(
        "ZULIP_RUST_PREPARED_EVENT_CLASSIFICATION", "PREPARED_EVENT_CLASSIFICATION_API"
    )
)

_fold_backend = (
    None
    if _legacy_requested or os.environ.get("ZULIP_RUST_PREPARED_EVENT_FOLD") == "0"
    else load_native_contract("ZULIP_RUST_PREPARED_EVENT_FOLD", "PREPARED_EVENT_FOLD_API")
)

_merge_backend = (
    None
    if _legacy_requested or os.environ.get("ZULIP_RUST_PREPARED_EVENT_MERGE") == "0"
    else load_native_contract("ZULIP_RUST_PREPARED_EVENT_MERGE", "PREPARED_EVENT_MERGE_API")
)

try:
    _backend = import_module("_zulip_backend") if _legacy_requested else None
except ModuleNotFoundError as error:
    if error.name != "_zulip_backend":
        raise
    _backend = None


_client_realm_emoji_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_CLIENT_REALM_EMOJI_EVENTS", "PREPARED_CLIENT_REALM_EMOJI_EVENTS_API"
)
_build_prepared_client_realm_emoji_events = getattr(
    _client_realm_emoji_backend, "build_prepared_client_realm_emoji_events", None
)


def build_client_realm_emoji_events(
    event: Mapping[str, Any],
) -> tuple[dict[str, Any], dict[str, Any]] | None:
    if type(event) is dict and callable(_build_prepared_client_realm_emoji_events):
        return cast(
            tuple[dict[str, Any], dict[str, Any]], _build_prepared_client_realm_emoji_events(event)
        )
    return None


_legacy_profile_fields_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_CLIENT_PROFILE_FIELDS_EVENT", "PREPARED_CLIENT_PROFILE_FIELDS_EVENT_API"
)
_build_prepared_legacy_profile_fields_event = getattr(
    _legacy_profile_fields_backend, "build_prepared_legacy_profile_fields_event", None
)


def build_legacy_profile_fields_event(
    event: Mapping[str, Any], deepcopy: Callable[..., object], downgrade: Callable[..., object]
) -> dict[str, Any] | None:
    if type(event) is dict and callable(_build_prepared_legacy_profile_fields_event):
        return cast(
            dict[str, Any], _build_prepared_legacy_profile_fields_event(event, deepcopy, downgrade)
        )
    return None


_empty_topic_fallback_backend = load_native_contract(
    "ZULIP_RUST_CLIENT_EMPTY_TOPIC_FALLBACK", "CLIENT_EMPTY_TOPIC_FALLBACK_API"
)
_build_client_empty_topic_fallback = getattr(
    _empty_topic_fallback_backend, "build_client_empty_topic_fallback", None
)


def client_empty_topic_fallback(
    event: Mapping[str, Any], field: str, fallback: str
) -> dict[str, Any] | None:
    if type(event) is dict and callable(_build_client_empty_topic_fallback):
        return cast(
            dict[str, Any] | None, _build_client_empty_topic_fallback(event, field, fallback)
        )
    return None


_archived_channel_marker_backend = load_native_contract(
    "ZULIP_RUST_CLIENT_ARCHIVED_CHANNEL_MARKER", "CLIENT_ARCHIVED_CHANNEL_MARKER_API"
)
_strip_client_archived_channel_marker = getattr(
    _archived_channel_marker_backend, "strip_client_archived_channel_marker", None
)


def client_archived_channel_marker(
    event: Mapping[str, Any], field: str
) -> tuple[dict[str, Any], bool] | None:
    if type(event) is dict and callable(_strip_client_archived_channel_marker):
        return cast(
            tuple[dict[str, Any], bool] | None, _strip_client_archived_channel_marker(event, field)
        )
    return None


_realm_user_add_marker_backend = load_native_contract(
    "ZULIP_RUST_CLIENT_REALM_USER_ADD_MARKER", "CLIENT_REALM_USER_ADD_MARKER_API"
)
_strip_client_realm_user_add_marker = getattr(
    _realm_user_add_marker_backend, "strip_client_realm_user_add_marker", None
)


def client_realm_user_add_marker(event: Mapping[str, Any]) -> tuple[dict[str, Any], bool] | None:
    native = _strip_client_realm_user_add_marker
    if type(event) is dict and native is not None:
        return cast("tuple[dict[str, Any], bool] | None", native(event))
    return None


_user_group_marker_backend = load_native_contract(
    "ZULIP_RUST_CLIENT_USER_GROUP_MARKER", "CLIENT_USER_GROUP_MARKER_API"
)
_strip_client_user_group_marker = getattr(
    _user_group_marker_backend, "strip_client_user_group_marker", None
)


def client_user_group_marker(
    event: Mapping[str, Any], field: str
) -> tuple[dict[str, Any], bool] | None:
    if type(event) is dict and callable(_strip_client_user_group_marker):
        return cast(
            tuple[dict[str, Any], bool] | None, _strip_client_user_group_marker(event, field)
        )
    return None


_unread_stream_topics_backend = load_native_contract(
    "ZULIP_RUST_CLIENT_UNREAD_STREAM_TOPICS", "CLIENT_UNREAD_STREAM_TOPICS_API"
)
_rewrite_prepared_unread_stream_topics = getattr(
    _unread_stream_topics_backend, "rewrite_prepared_unread_stream_topics", None
)


def rewrite_prepared_unread_stream_topics(details: object, fallback: str) -> bool:
    return callable(_rewrite_prepared_unread_stream_topics) and (
        _rewrite_prepared_unread_stream_topics(details, fallback) is True
    )


_message_notification_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_MESSAGE_NOTIFICATION_DATA", "PREPARED_MESSAGE_NOTIFICATION_DATA_API"
)
_prepare_message_notification_data = getattr(
    _message_notification_backend, "prepare_message_notification_data", None
)


def prepare_message_notification_data(
    source: dict[str, Any], mentioned_group: int | None
) -> dict[str, Any]:
    native = _prepare_message_notification_data
    if native is not None and type(source) is dict:
        prepared = native(source, mentioned_group)
        if prepared is not None:
            return cast(dict[str, Any], prepared)
    internal = {**source}
    internal.pop("user_id")
    internal["mentioned_user_group_id"] = mentioned_group
    return internal


_client_message_event_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_CLIENT_MESSAGE_EVENT", "PREPARED_CLIENT_MESSAGE_EVENT_API"
)
_build_prepared_client_message_event = getattr(
    _client_message_event_backend, "build_prepared_client_message_event", None
)


def build_client_message_event(
    message: dict[str, Any], flags: Collection[str], extra: Mapping[str, Any] | None
) -> dict[str, Any]:
    native = _build_prepared_client_message_event
    if native is not None and (extra is None or type(extra) is dict):
        prepared = native(message, flags, extra)
        if prepared is not None:
            return cast(dict[str, Any], prepared)
    event = dict(type="message", message=message, flags=flags)
    if extra is not None:
        event.update(extra)
    return event


_message_update_fields_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_MESSAGE_UPDATE_FIELDS", "PREPARED_MESSAGE_UPDATE_FIELDS_API"
)
_merge_prepared_message_update_fields = getattr(
    _message_update_fields_backend, "merge_prepared_message_update_fields", None
)


def merge_prepared_message_update_fields(
    template: dict[str, Any], user_data: Mapping[str, Any]
) -> dict[str, Any] | None:
    native = _merge_prepared_message_update_fields
    if native is None or type(template) is not dict or type(user_data) is not dict:
        return None
    return cast("dict[str, Any] | None", native(template, user_data))


_message_update_topics_backend = load_native_contract(
    "ZULIP_RUST_CLIENT_MESSAGE_UPDATE_TOPICS", "CLIENT_MESSAGE_UPDATE_TOPICS_API"
)
_rewrite_prepared_message_update_topics = getattr(
    _message_update_topics_backend, "rewrite_prepared_message_update_topics", None
)


def rewrite_prepared_message_update_topics(
    event: dict[str, Any], original_field: str, updated_field: str, fallback: str
) -> bool:
    return (
        type(event) is dict
        and callable(_rewrite_prepared_message_update_topics)
        and (
            _rewrite_prepared_message_update_topics(event, original_field, updated_field, fallback)
            is True
        )
    )


_single_message_deletion_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_SINGLE_MESSAGE_DELETION", "PREPARED_SINGLE_MESSAGE_DELETION_API"
)
_build_prepared_single_message_deletion = getattr(
    _single_message_deletion_backend, "build_prepared_single_message_deletion", None
)


def build_prepared_single_message_deletion(
    event: Mapping[str, Any], message_id: object
) -> dict[str, Any] | None:
    if type(event) is dict and callable(_build_prepared_single_message_deletion):
        return cast(
            dict[str, Any] | None, _build_prepared_single_message_deletion(event, message_id)
        )
    return None


_delete_empty_topic_fallback_backend = load_native_contract(
    "ZULIP_RUST_CLIENT_DELETE_EMPTY_TOPIC_FALLBACK", "CLIENT_DELETE_EMPTY_TOPIC_FALLBACK_API"
)
_build_client_delete_empty_topic_fallback = getattr(
    _delete_empty_topic_fallback_backend, "build_client_empty_topic_fallback", None
)


def client_delete_empty_topic_fallback(
    event: Mapping[str, Any], fallback: str
) -> dict[str, Any] | None:
    if type(event) is dict and callable(_build_client_delete_empty_topic_fallback):
        return cast(
            dict[str, Any] | None,
            _build_client_delete_empty_topic_fallback(event, "topic", fallback),
        )
    return None


def classify(event: object) -> str | None:
    backend = _backend if _legacy_requested else _classification_backend
    native = getattr(backend, "classify_queued_event", None)
    if native is None:
        return None
    return cast("str | None", native(event))


def fold_flag_event(previous: object, current: object) -> bool:
    backend = _backend if _legacy_requested else _fold_backend
    native = getattr(backend, "fold_queued_flag_event", None)
    return native is not None and cast(bool, native(previous, current))


def merge(queue: object, virtual_events: object) -> list[dict[str, object]] | None:
    if _legacy_requested:
        native = getattr(_backend, "merge_queued_events", None)
    else:
        native = getattr(_merge_backend, "merge_prepared_queued_events", None)
    if native is None:
        return None
    return cast("list[dict[str, object]] | None", native(queue, deque, virtual_events))


def public_events(events: object) -> list[dict[str, object]] | None:
    native = getattr(_backend, "public_queued_events", None)
    if native is None:
        return None
    return cast("list[dict[str, object]] | None", native(events))


Acknowledgment = Literal["accepted", "stale", "missing"]

_storage_backend = (
    load_native_contract("ZULIP_RUST_EVENT_STORAGE", "EVENT_STORAGE_API")
    if os.environ.get("ZULIP_RUST_EVENT_STORAGE") == "1"
    else None
)
_restore_event_storage = getattr(_storage_backend, "restore_event_storage", None)
_prepare_event_storage_message = getattr(_storage_backend, "prepare_event_storage_message", None)


class EventStorage(Protocol):
    def push(self, event: Mapping[str, Any], prepared_message: object | None, /) -> bool: ...

    def acknowledge(self, cursor: int, /) -> Acknowledgment | None: ...

    def empty(self) -> bool: ...

    def contents(self, include_internal: bool, /) -> list[dict[str, Any]]: ...

    def snapshot(self, queue_id: str, /) -> dict[str, Any]: ...


def restore_storage(snapshot: dict[str, Any]) -> EventStorage | None:
    if _restore_event_storage is None:
        return None
    return cast(EventStorage | None, _restore_event_storage(snapshot))


def prepare_storage_message(message: dict[str, Any]) -> object | None:
    if _prepare_event_storage_message is None:
        return None
    return _prepare_event_storage_message(message)


_ack_backend = (
    load_native_contract("ZULIP_RUST_EVENT_ACKNOWLEDGMENT", "EVENT_ACKNOWLEDGMENT_API")
    if os.environ.get("ZULIP_RUST_EVENT_ACKNOWLEDGMENT") == "1"
    else None
)
_acknowledge_queued_events = getattr(_ack_backend, "acknowledge_queued_events", None)


def acknowledge(
    queue: object, newest_pruned_id: int | None, through_id: int
) -> tuple[int | None, Acknowledgment] | None:
    if _acknowledge_queued_events is None:
        return None
    return cast(
        "tuple[int | None, Acknowledgment] | None",
        _acknowledge_queued_events(queue, deque, newest_pruned_id, through_id),
    )


_poll_backend = (
    load_native_contract("ZULIP_RUST_EVENT_POLLING", "EVENT_POLLING_API")
    if os.environ.get("ZULIP_RUST_EVENT_POLLING") == "1"
    else None
)
_poll_connection = getattr(_poll_backend, "EventPollConnection", None)
_lookup_event_queue = getattr(_poll_backend, "lookup_event_queue", None)
_prepare_event_poll = getattr(_poll_backend, "prepare_event_poll", None)


class PollConnection(Protocol):
    @property
    def handler_id(self) -> int | None: ...

    @property
    def client_name(self) -> str | None: ...

    def attach(self, handler_id: int, client_name: str, /) -> None: ...

    def detach(self, expected_handler: int | None, /) -> tuple[int, str | None] | None: ...


@dataclass(slots=True)
class PythonPollConnection:
    handler_id: int | None = None
    client_name: str | None = None

    def attach(self, handler_id: int, client_name: str) -> None:
        self.handler_id = handler_id
        self.client_name = client_name

    def detach(self, expected_handler: int | None) -> tuple[int, str | None] | None:
        handler = self.handler_id
        if handler is None or (expected_handler is not None and handler != expected_handler):
            return None
        name = self.client_name
        self.handler_id = None
        self.client_name = None
        return handler, name


def new_poll_connection() -> PollConnection:
    if _poll_connection is not None:
        return cast(PollConnection, _poll_connection())
    return PythonPollConnection()


class OwnedQueue(Protocol):
    @property
    def user_profile_id(self) -> int: ...


QueueDescriptor = TypeVar("QueueDescriptor", bound=OwnedQueue)


def lookup_queue(
    clients: dict[str, QueueDescriptor], user_id: int, queue_id: str
) -> tuple[QueueDescriptor | None, bool]:
    if _lookup_event_queue is not None:
        return cast(
            "tuple[QueueDescriptor | None, bool]", _lookup_event_queue(clients, user_id, queue_id)
        )
    client = clients.get(queue_id)
    return client, client is not None and user_id == client.user_profile_id


PollStatus = Literal["stale", "missing", "ready", "wait"]


class PollQueue(Protocol):
    def acknowledge(self, cursor: int, /) -> Acknowledgment: ...

    def empty(self) -> bool: ...


class PollClient(Protocol):
    @property
    def event_queue(self) -> PollQueue: ...

    def finish_current_handler(self) -> bool: ...


def prepare_poll(client: PollClient, cursor: int, dont_block: bool) -> tuple[PollStatus, bool]:
    if _prepare_event_poll is not None:
        return cast("tuple[PollStatus, bool]", _prepare_event_poll(client, cursor, dont_block))
    acknowledgment = client.event_queue.acknowledge(cursor)
    if acknowledgment != "accepted":
        return acknowledgment, False
    replaced = client.finish_current_handler()
    return "ready" if not client.event_queue.empty() or dont_block else "wait", replaced


_gc_backend = (
    load_native_contract("ZULIP_RUST_EVENT_QUEUE_GC", "EVENT_QUEUE_GC_API")
    if os.environ.get("ZULIP_RUST_EVENT_QUEUE_GC") == "1"
    else None
)
_plan_event_queue_gc = getattr(_gc_backend, "plan_event_queue_gc", None)
_collect_event_queues = getattr(_gc_backend, "collect_event_queues", None)

QueueSweep = tuple[set[str], set[int], set[int], set[str], set[int]]


def plan_gc(clients: object, now: float, offline_timeout: int) -> QueueSweep | None:
    if _plan_event_queue_gc is None:
        return None
    return cast(QueueSweep, _plan_event_queue_gc(clients, now, offline_timeout))


def collect(
    expired: AbstractSet[str],
    user_index: tuple[object, AbstractSet[int]],
    realm_index: tuple[object, AbstractSet[int]],
    clients: object,
    web_reload_clients: object,
    hooks: object,
) -> bool:
    if _collect_event_queues is None:
        return False
    _collect_event_queues(expired, user_index, realm_index, clients, web_reload_clients, hooks)
    return True

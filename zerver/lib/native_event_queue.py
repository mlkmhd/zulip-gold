"""Native operations on events that Tornado has already selected."""

import os
from collections import deque
from collections.abc import Callable, Collection, Mapping
from importlib import import_module
from typing import Any, cast

from zerver.lib.native_backend import load_native_contract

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

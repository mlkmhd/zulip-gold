import time
from collections import defaultdict
from collections.abc import Callable, Mapping, Sequence
from datetime import datetime, timedelta
from typing import Any

from django.conf import settings
from django.utils.timezone import now as timezone_now

from zerver.lib import native_presence
from zerver.lib import timestamp as timestamp_module
from zerver.lib.native_backend import load_native_contract
from zerver.lib.timestamp import datetime_to_timestamp
from zerver.lib.users import check_user_can_access_all_users, get_accessible_user_ids
from zerver.models import Realm, UserPresence, UserProfile

_rust_presence_cursor = load_native_contract(
    "ZULIP_RUST_PREPARED_PRESENCE_CURSOR", "PREPARED_PRESENCE_CURSOR_API"
)
_prepared_presence_cursor = getattr(_rust_presence_cursor, "prepared_presence_cursor", None)


_rust_presence_response = load_native_contract(
    "ZULIP_RUST_PREPARED_PRESENCE_RESPONSE", "PREPARED_PRESENCE_RESPONSE_API"
)
_prepared_presence_response = getattr(_rust_presence_response, "prepared_presence_response", None)
_prepared_legacy_realm_presence_response = getattr(
    _rust_presence_response, "prepared_legacy_realm_presence_response", None
)


def presence_cursor_for_rows(
    rows: Sequence[Mapping[str, Any]], last_update_id_fetched_by_client: int | None
) -> int | None:
    if _prepared_presence_cursor is not None and type(rows) is list:
        native = _prepared_presence_cursor(rows, last_update_id_fetched_by_client)
        if native is not None:
            return native
    if rows:
        return max(row["last_update_id"] for row in rows)
    if last_update_id_fetched_by_client is not None:
        # With no new updates, keep the last cursor the client saw.
        return last_update_id_fetched_by_client
    return -1


def _is_exact_presence_bool(value: object) -> bool:
    return type(value) is bool


def _can_format_presence_rows(all_rows: Sequence[Mapping[str, Any]], slim_presence: bool) -> bool:
    return (
        type(all_rows) is list
        and _is_exact_presence_bool(slim_presence)
        and datetime_to_timestamp is _REFERENCE_TIMESTAMP
        and timestamp_module.verify_UTC is _REFERENCE_VERIFY_UTC
        and user_presence_datetime_with_date_joined_default is _REFERENCE_DATE_DEFAULT
        and (
            (slim_presence and get_modern_user_presence_info is _REFERENCE_MODERN)
            or (
                not slim_presence
                and timedelta is _REFERENCE_TIMEDELTA
                and get_legacy_user_presence_info is _REFERENCE_LEGACY
                and format_legacy_presence_dict is _REFERENCE_LEGACY_DETAILS
            )
        )
    )


def get_presence_dicts_for_rows(
    all_rows: Sequence[Mapping[str, Any]], slim_presence: bool
) -> dict[str, dict[str, Any]]:
    # This function takes the presence data fetched from the database and
    # turn it into an appropriate format for the API to return to clients.
    # Used by the endpoints that fetch presence data:
    # 1) `POST /users/me/presence`: https://zulip.com/api/update-presence
    # 2) `POST /register` when presence data is requested:
    #    https://zulip.com/api/register-queue
    # 3) `GET /users/{user_id_or_email}/presence`: https://zulip.com/api/get-user-presence
    if native_presence.prepared_rows_enabled() and _can_format_presence_rows(
        all_rows, slim_presence
    ):
        spec = None if slim_presence or not all_rows else _legacy_spec()
        if slim_presence or not all_rows or spec is not None:
            native = native_presence.format_rows(all_rows, spec)
            if native is not None:
                return native

    if slim_presence:
        # Stringify user_id here, since it's gonna be turned
        # into a string anyway by JSON, and it keeps mypy happy.
        get_user_key = lambda row: str(row["user_profile_id"])
        get_user_presence_info = get_modern_user_presence_info
    else:
        get_user_key = lambda row: row["user_profile__email"]
        get_user_presence_info = get_legacy_user_presence_info

    user_statuses: dict[str, dict[str, Any]] = {}

    for presence_row in all_rows:
        user_key = get_user_key(presence_row)

        last_active_time = user_presence_datetime_with_date_joined_default(
            presence_row["last_active_time"], presence_row["user_profile__date_joined"]
        )
        last_connected_time = user_presence_datetime_with_date_joined_default(
            presence_row["last_connected_time"], presence_row["user_profile__date_joined"]
        )

        info = get_user_presence_info(
            last_active_time,
            last_connected_time,
        )
        user_statuses[user_key] = info

    return user_statuses


def user_presence_datetime_with_date_joined_default(
    dt: datetime | None, date_joined: datetime
) -> datetime:
    """
    Our data models support UserPresence objects not having None
    values for last_active_time/last_connected_time. The legacy API
    however has always sent timestamps, so for backward
    compatibility we cannot send such values through the API and need
    to default to a sane

    This helper functions expects to take a last_active_time or
    last_connected_time value and the date_joined of the user, which
    will serve as the default value if the first argument is None.
    """
    if dt is None:
        return date_joined

    return dt


def get_modern_user_presence_info(
    last_active_time: datetime, last_connected_time: datetime
) -> dict[str, Any]:
    if (
        datetime_to_timestamp is _REFERENCE_TIMESTAMP
        and timestamp_module.verify_UTC is _REFERENCE_VERIFY_UTC
    ):
        native = native_presence.format_modern_timestamps(last_active_time, last_connected_time)
        if native is not None:
            return native
    # TODO: Do further bandwidth optimizations to this structure.
    result = {}
    result["active_timestamp"] = datetime_to_timestamp(last_active_time)
    result["idle_timestamp"] = datetime_to_timestamp(last_connected_time)
    return result


def get_legacy_user_presence_info(
    last_active_time: datetime, last_connected_time: datetime
) -> dict[str, Any]:
    """
    Reformats the modern UserPresence data structure so that legacy
    API clients can still access presence data.
    We expect this code to remain mostly unchanged until we can delete it.
    """

    if (
        native_presence.legacy_display_enabled()
        and datetime_to_timestamp is _REFERENCE_TIMESTAMP
        and timestamp_module.verify_UTC is _REFERENCE_VERIFY_UTC
        and timedelta is _REFERENCE_TIMEDELTA
        and format_legacy_presence_dict is _REFERENCE_LEGACY_DETAILS
    ):
        spec = _legacy_spec()
        if spec is not None:
            native = native_presence.format_legacy_display(
                last_active_time, last_connected_time, spec, aggregate=True
            )
            if native is not None:
                return native

    # Now we put things together in the legacy presence format with
    # one client + an `aggregated` field.
    #
    # TODO: Look at whether we can drop to just the "aggregated" field
    # if no clients look at the rest.
    most_recent_info = format_legacy_presence_dict(last_active_time, last_connected_time)

    result = {}

    # The word "aggregated" here is possibly misleading.
    # It's really just the most recent client's info.
    result["aggregated"] = dict(
        client=most_recent_info["client"],
        status=most_recent_info["status"],
        timestamp=most_recent_info["timestamp"],
    )

    result["website"] = most_recent_info

    return result


def format_legacy_presence_dict(
    last_active_time: datetime, last_connected_time: datetime
) -> dict[str, Any]:
    """
    This function assumes it's being called right after the presence object was updated,
    and is not meant to be used on old presence data.
    """
    if (
        native_presence.legacy_display_enabled()
        and datetime_to_timestamp is _REFERENCE_TIMESTAMP
        and timestamp_module.verify_UTC is _REFERENCE_VERIFY_UTC
        and timedelta is _REFERENCE_TIMEDELTA
    ):
        spec = _legacy_spec()
        if spec is not None:
            native = native_presence.format_legacy_display(
                last_active_time, last_connected_time, spec
            )
            if native is not None:
                return native

    if (
        last_active_time
        + timedelta(seconds=settings.PRESENCE_LEGACY_EVENT_OFFSET_FOR_ACTIVITY_SECONDS)
        >= last_connected_time
    ):
        status = UserPresence.LEGACY_STATUS_ACTIVE
        timestamp = datetime_to_timestamp(last_active_time)
    else:
        status = UserPresence.LEGACY_STATUS_IDLE
        timestamp = datetime_to_timestamp(last_connected_time)

    # This field was never used by clients of the legacy API, so we
    # just set it to a fixed value for API format compatibility.
    pushable = False

    return dict(client="website", status=status, timestamp=timestamp, pushable=pushable)


def _legacy_spec() -> native_presence.LegacySpec | None:
    active = vars(UserPresence).get("LEGACY_STATUS_ACTIVE")
    idle = vars(UserPresence).get("LEGACY_STATUS_IDLE")
    offset = settings.PRESENCE_LEGACY_EVENT_OFFSET_FOR_ACTIVITY_SECONDS
    if type(active) is not str or type(idle) is not str or type(offset) is not int:
        return None
    return offset, active, idle


_REFERENCE_GET_PRESENCE_ROWS = get_presence_dicts_for_rows
_REFERENCE_PRESENCE_CURSOR = presence_cursor_for_rows
_REFERENCE_TIMESTAMP = datetime_to_timestamp
_REFERENCE_VERIFY_UTC = timestamp_module.verify_UTC
_REFERENCE_TIMEDELTA = timedelta
_REFERENCE_DATE_DEFAULT = user_presence_datetime_with_date_joined_default
_REFERENCE_MODERN = get_modern_user_presence_info
_REFERENCE_LEGACY = get_legacy_user_presence_info
_REFERENCE_LEGACY_DETAILS = format_legacy_presence_dict


def format_single_user_presence_response(
    rows: object,
    target_id: int,
    target_email: str,
    clock_and_server_time: tuple[Callable[[], int], float],
) -> dict[str, object] | None:
    if (
        datetime_to_timestamp is not _REFERENCE_TIMESTAMP
        or timestamp_module.verify_UTC is not _REFERENCE_VERIFY_UTC
        or user_presence_datetime_with_date_joined_default is not _REFERENCE_DATE_DEFAULT
        or get_modern_user_presence_info is not _REFERENCE_MODERN
        or get_legacy_user_presence_info is not _REFERENCE_LEGACY
        or format_legacy_presence_dict is not _REFERENCE_LEGACY_DETAILS
        or timedelta is not _REFERENCE_TIMEDELTA
    ):
        return None
    spec = _legacy_spec()
    if spec is None:
        return None
    return native_presence.single_user_from_rows(
        rows, target_id, target_email, spec, settings.OFFLINE_THRESHOLD_SECS, clock_and_server_time
    )


def get_presence_for_user(
    user_profile_id: int, slim_presence: bool = False
) -> dict[str, dict[str, Any]]:
    query = UserPresence.objects.filter(user_profile_id=user_profile_id).values(
        "last_active_time",
        "last_connected_time",
        "user_profile__email",
        "user_profile_id",
        "user_profile__enable_offline_push_notifications",
        "user_profile__date_joined",
    )
    presence_rows = list(query)

    return get_presence_dicts_for_rows(presence_rows, slim_presence)


def get_presence_dict_by_realm(
    realm: Realm,
    slim_presence: bool = False,
    last_update_id_fetched_by_client: int | None = None,
    history_limit_days: int | None = None,
    requesting_user_profile: UserProfile | None = None,
) -> tuple[dict[str, dict[str, Any]], int]:
    now = timezone_now()
    if history_limit_days is not None:
        fetch_since_datetime = now - timedelta(days=history_limit_days)
    else:
        # The original behavior for this API was to return last two weeks
        # of data at most, so we preserve that when the history_limit_days
        # param is not provided.
        fetch_since_datetime = now - timedelta(days=14)

    kwargs: dict[str, object] = dict()
    if last_update_id_fetched_by_client is not None:
        kwargs["last_update_id__gt"] = last_update_id_fetched_by_client

    if last_update_id_fetched_by_client is None or last_update_id_fetched_by_client <= 0:
        # If the client already has fetched some presence data, as indicated by
        # last_update_id_fetched_by_client, then filtering by last_connected_time
        # is redundant, as it shouldn't affect the results.
        kwargs["last_connected_time__gte"] = fetch_since_datetime

    if history_limit_days != 0:
        query = UserPresence.objects.filter(
            realm_id=realm.id,
            user_profile__is_active=True,
            user_profile__is_bot=False,
            **kwargs,
        )
    else:
        # If history_limit_days is 0, the client doesn't want any presence data.
        # Explicitly return an empty QuerySet to avoid a query or races which
        # might cause a UserPresence row to get fetched if it gets updated
        # during the execution of this function.
        query = UserPresence.objects.none()

    if settings.CAN_ACCESS_ALL_USERS_GROUP_LIMITS_PRESENCE and not check_user_can_access_all_users(
        requesting_user_profile
    ):
        assert requesting_user_profile is not None
        accessible_user_ids = get_accessible_user_ids(requesting_user_profile)
        query = query.filter(user_profile_id__in=accessible_user_ids)

    presence_rows = list(
        query.values(
            "last_active_time",
            "last_connected_time",
            "user_profile__email",
            "user_profile_id",
            "user_profile__enable_offline_push_notifications",
            "user_profile__date_joined",
            "last_update_id",
        )
    )
    if (
        get_presence_dicts_for_rows is _REFERENCE_GET_PRESENCE_ROWS
        and presence_cursor_for_rows is _REFERENCE_PRESENCE_CURSOR
        and _can_format_presence_rows(presence_rows, slim_presence)
    ):
        spec = None if slim_presence or not presence_rows else _legacy_spec()
        if slim_presence or not presence_rows or spec is not None:
            snapshot = native_presence.format_rows_and_cursor(
                presence_rows, spec, last_update_id_fetched_by_client
            )
            if snapshot is not None:
                return snapshot

    last_update_id_fetched_by_server = presence_cursor_for_rows(
        presence_rows, last_update_id_fetched_by_client
    )

    assert last_update_id_fetched_by_server is not None
    return get_presence_dicts_for_rows(
        presence_rows, slim_presence
    ), last_update_id_fetched_by_server


def get_presences_for_realm(
    realm: Realm,
    slim_presence: bool,
    last_update_id_fetched_by_client: int | None,
    history_limit_days: int | None,
    requesting_user_profile: UserProfile,
) -> tuple[dict[str, dict[str, dict[str, Any]]], int]:
    if realm.presence_disabled:  # nocoverage
        # Return an empty dict if presence is disabled in this realm
        return defaultdict(dict), -1

    return get_presence_dict_by_realm(
        realm,
        slim_presence,
        last_update_id_fetched_by_client,
        history_limit_days,
        requesting_user_profile=requesting_user_profile,
    )


_REFERENCE_PRESENCES_FOR_REALM = get_presences_for_realm


def get_presence_response(
    requesting_user_profile: UserProfile,
    slim_presence: bool,
    last_update_id_fetched_by_client: int | None = None,
    history_limit_days: int | None = None,
) -> dict[str, Any]:
    realm = requesting_user_profile.realm
    if (
        _prepared_presence_response is not None
        and get_presences_for_realm is _REFERENCE_PRESENCES_FOR_REALM
    ):
        return _prepared_presence_response(
            time.time,
            lambda: get_presences_for_realm(
                realm,
                slim_presence,
                last_update_id_fetched_by_client,
                history_limit_days,
                requesting_user_profile,
            ),
        )

    server_timestamp = time.time()
    presences, last_update_id_fetched_by_server = get_presences_for_realm(
        realm,
        slim_presence,
        last_update_id_fetched_by_client,
        history_limit_days,
        requesting_user_profile=requesting_user_profile,
    )

    response_dict = dict(
        presences=presences,
        server_timestamp=server_timestamp,
        presence_last_update_id=last_update_id_fetched_by_server,
    )

    return response_dict


def get_legacy_realm_presence_response(requesting_user_profile: UserProfile) -> dict[str, Any]:
    if (
        _prepared_legacy_realm_presence_response is not None
        and get_presences_for_realm is _REFERENCE_PRESENCES_FOR_REALM
    ):
        realm = requesting_user_profile.realm
        return _prepared_legacy_realm_presence_response(
            time.time,
            lambda: get_presences_for_realm(realm, False, None, None, requesting_user_profile),
        )

    data = get_presence_response(requesting_user_profile, slim_presence=False)
    data.pop("presence_last_update_id", None)
    return data

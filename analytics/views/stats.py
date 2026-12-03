import logging
from collections import defaultdict
from collections.abc import Callable, Iterable, Iterator
from datetime import datetime, timedelta, timezone
from typing import Annotated, Any, Literal, Optional, TypeAlias, TypeVar, cast

from django.conf import settings
from django.db.models import QuerySet
from django.http import HttpRequest, HttpResponse, HttpResponseNotFound
from django.shortcuts import render
from django.utils import translation
from django.utils.timezone import now as timezone_now
from django.utils.translation import gettext as _
from pydantic import BeforeValidator, Json, NonNegativeInt

from analytics.lib.counts import COUNT_STATS, CountStat
from analytics.lib.time_utils import time_range
from analytics.models import (
    BaseCount,
    InstallationCount,
    RealmCount,
    StreamCount,
    UserCount,
    installation_epoch,
)
from zerver.decorator import (
    require_non_guest_user,
    require_server_admin,
    require_server_admin_api,
    to_utc_datetime,
    zulip_login_required,
)
from zerver.lib.exceptions import JsonableError
from zerver.lib.i18n import get_and_set_request_language, get_language_translation_data
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.streams import access_stream_by_id
from zerver.lib.timestamp import convert_to_UTC
from zerver.lib.typed_endpoint import PathOnly, typed_endpoint
from zerver.models import Client, Realm, Stream, UserProfile
from zerver.models.realms import get_realm

if settings.ZILENCER_ENABLED:
    from zilencer.models import RemoteInstallationCount, RemoteRealmCount, RemoteZulipServer

MAX_TIME_FOR_FULL_ANALYTICS_GENERATION = timedelta(days=1, minutes=30)


try:
    _rust_client_series = load_native_contract(
        "ZULIP_RUST_ANALYTICS_CLIENT_SERIES", "ANALYTICS_CLIENT_SERIES_API"
    )
except ImportError:
    _rust_client_series = None

_rewrite_analytics_client_series = getattr(
    _rust_client_series, "rewrite_analytics_client_series", None
)


try:
    _rust_chart_order = load_native_contract(
        "ZULIP_RUST_ANALYTICS_CHART_ORDER", "ANALYTICS_CHART_ORDER_API"
    )
except ImportError:
    _rust_chart_order = None

_order_analytics_chart_totals = getattr(_rust_chart_order, "order_analytics_chart_totals", None)
_order_analytics_chart_clients = getattr(_rust_chart_order, "order_analytics_chart_clients", None)


try:
    _rust_time_buckets = load_native_contract(
        "ZULIP_RUST_ANALYTICS_TIME_BUCKETS", "ANALYTICS_TIME_BUCKETS_API"
    )
except ImportError:
    _rust_time_buckets = None

_plan_analytics_time_buckets = getattr(_rust_time_buckets, "plan_analytics_time_buckets", None)
_CHART_EPOCH = datetime.min.replace(tzinfo=timezone.utc)
_CHART_HOUR_MICROSECONDS = 3_600_000_000
_CHART_DAY_MICROSECONDS = 24 * _CHART_HOUR_MICROSECONDS


try:
    _rust_subgroup_projection = load_native_contract(
        "ZULIP_RUST_ANALYTICS_SUBGROUP_PROJECTION", "ANALYTICS_SUBGROUP_PROJECTION_API"
    )
except ImportError:
    _rust_subgroup_projection = None

_project_analytics_subgroup_series = getattr(
    _rust_subgroup_projection, "project_analytics_subgroup_series", None
)

_group_prepared_analytics_rows = getattr(
    _rust_subgroup_projection, "group_prepared_analytics_rows", None
)


try:
    _rust_chart_timestamp_display = load_native_contract(
        "ZULIP_RUST_CHART_TIMESTAMP_DISPLAY", "ANALYTICS_CHART_TIMESTAMP_API"
    )
except ImportError:
    _rust_chart_timestamp_display = None

_rust_truncate_chart_timestamp_display = getattr(
    _rust_chart_timestamp_display, "truncate_chart_timestamp_display", None
)


_chart_payload_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_ANALYTICS_CHART_PAYLOAD", "PREPARED_ANALYTICS_CHART_PAYLOAD_API"
)
_finish_prepared_analytics_chart_payload = getattr(
    _chart_payload_backend, "finish_prepared_analytics_chart_payload", None
)


_chart_definition_backend = load_native_contract(
    "ZULIP_RUST_ANALYTICS_CHART_DEFINITION", "ANALYTICS_CHART_DEFINITION_API"
)
_describe_analytics_chart = getattr(_chart_definition_backend, "describe_analytics_chart", None)


ChartDefinition: TypeAlias = tuple[
    Literal["aggregate", "user", "stream"],
    Literal["none", "localized_totals", "clients"],
    bool,
    list[tuple[str, list[tuple[str | None, str]]]],
]


def _chart_definition(chart_name: str) -> ChartDefinition | None:
    if _describe_analytics_chart is not None:
        native = cast("ChartDefinition | None", _describe_analytics_chart(chart_name))
        if native is not None:
            return native

    is_bot: list[tuple[str | None, str]] = [("false", "human"), ("true", "bot")]
    if chart_name == "number_of_humans":
        return (
            "aggregate",
            "none",
            True,
            [
                ("1day_actives::day", [(None, "_1day")]),
                ("realm_active_humans::day", [(None, "_15day")]),
                ("active_users_audit:is_bot:day", [("false", "all_time")]),
            ],
        )
    if chart_name == "messages_sent_over_time":
        return "user", "none", True, [("messages_sent:is_bot:hour", is_bot)]
    if chart_name == "messages_sent_by_message_type":
        return "user", "localized_totals", True, [("messages_sent:message_type:day", [])]
    if chart_name == "messages_sent_by_client":
        return "user", "clients", False, [("messages_sent:client:day", [])]
    if chart_name == "messages_read_over_time":
        return "user", "none", True, [("messages_read::hour", [(None, "read")])]
    if chart_name == "messages_sent_by_stream":
        return "stream", "none", True, [("messages_in_stream:is_bot:day", is_bot)]
    return None


def _fill_chart_payload(
    data: dict[str, Any],
    groups: Iterable[tuple[str, Iterable[dict[str, list[int]]]]],
    sort_labels: Callable[[dict[str, Any]], list[str]] | None,
) -> None:
    if _finish_prepared_analytics_chart_payload is not None:
        _finish_prepared_analytics_chart_payload(data, groups, sort_labels)
        return

    for label, values in groups:
        series: dict[str, list[int]] = {}
        data[label] = series
        for value in values:
            series.update(value)

    data["display_order"] = None if sort_labels is None else sort_labels(data)


def is_analytics_ready(realm: Realm) -> bool:
    return (timezone_now() - realm.date_created) > MAX_TIME_FOR_FULL_ANALYTICS_GENERATION


def render_stats(
    request: HttpRequest,
    data_url_suffix: str,
    realm: Realm | None,
    *,
    title: str | None = None,
    analytics_ready: bool = True,
) -> HttpResponse:
    assert request.user.is_authenticated

    if realm is not None:
        # Same query to get guest user count as in get_seat_count in corporate/lib/stripe.py.
        guest_users = UserProfile.objects.filter(
            realm=realm, is_active=True, is_bot=False, role=UserProfile.ROLE_GUEST
        ).count()
        space_used = realm.currently_used_upload_space_bytes()
        if title:
            pass
        else:
            title = realm.name or realm.string_id
    else:
        assert title
        guest_users = None
        space_used = None

    request_language = get_and_set_request_language(
        request,
        request.user.default_language,
        translation.get_language_from_path(request.path_info),
    )

    # Sync this with stats_params_schema in base_page_params.ts.
    page_params = dict(
        page_type="stats",
        data_url_suffix=data_url_suffix,
        upload_space_used=space_used,
        guest_users=guest_users,
        translation_data=get_language_translation_data(request_language),
    )

    return render(
        request,
        "analytics/stats.html",
        context=dict(
            target_name=title,
            page_params=page_params,
            analytics_ready=analytics_ready,
        ),
    )


@zulip_login_required
def stats(request: HttpRequest) -> HttpResponse:
    assert request.user.is_authenticated
    realm = request.user.realm
    if request.user.is_guest:
        # TODO: Make @zulip_login_required pass the UserProfile so we
        # can use @require_human_non_guest_user
        raise JsonableError(_("Not allowed for guest users"))
    return render_stats(request, "", realm, analytics_ready=is_analytics_ready(realm))


@require_server_admin
@typed_endpoint
def stats_for_realm(request: HttpRequest, *, realm_str: PathOnly[str]) -> HttpResponse:
    try:
        realm = get_realm(realm_str)
    except Realm.DoesNotExist:
        return HttpResponseNotFound()

    return render_stats(
        request,
        f"/realm/{realm_str}",
        realm,
        analytics_ready=is_analytics_ready(realm),
    )


@require_server_admin
@typed_endpoint
def stats_for_remote_realm(
    request: HttpRequest, *, remote_server_id: PathOnly[int], remote_realm_id: PathOnly[int]
) -> HttpResponse:
    assert settings.ZILENCER_ENABLED
    server = RemoteZulipServer.objects.get(id=remote_server_id)
    return render_stats(
        request,
        f"/remote/{server.id}/realm/{remote_realm_id}",
        None,
        title=f"Realm {remote_realm_id} on server {server.hostname}",
    )


@require_server_admin_api
@typed_endpoint
def get_chart_data_for_realm(
    request: HttpRequest,
    user_profile: UserProfile,
    /,
    *,
    realm_str: PathOnly[str],
    chart_name: str,
    min_length: Json[NonNegativeInt] | None = None,
    start: Annotated[datetime | None, BeforeValidator(to_utc_datetime)] = None,
    end: Annotated[datetime | None, BeforeValidator(to_utc_datetime)] = None,
) -> HttpResponse:
    try:
        realm = get_realm(realm_str)
    except Realm.DoesNotExist:
        raise JsonableError(_("Invalid organization"))

    return do_get_chart_data(
        request,
        user_profile,
        realm=realm,
        chart_name=chart_name,
        min_length=min_length,
        start=start,
        end=end,
    )


@require_non_guest_user
@typed_endpoint
def get_chart_data_for_stream(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    stream_id: PathOnly[int],
    chart_name: str,
    min_length: Json[NonNegativeInt] | None = None,
    start: Annotated[datetime | None, BeforeValidator(to_utc_datetime)] = None,
    end: Annotated[datetime | None, BeforeValidator(to_utc_datetime)] = None,
) -> HttpResponse:
    stream, _sub = access_stream_by_id(
        user_profile,
        stream_id,
        require_content_access=False,
    )

    return do_get_chart_data(
        request,
        user_profile,
        stream=stream,
        chart_name=chart_name,
        min_length=min_length,
        start=start,
        end=end,
    )


@require_server_admin_api
@typed_endpoint
def get_chart_data_for_remote_realm(
    request: HttpRequest,
    user_profile: UserProfile,
    /,
    *,
    remote_server_id: PathOnly[int],
    remote_realm_id: PathOnly[int],
    chart_name: str,
    min_length: Json[NonNegativeInt] | None = None,
    start: Annotated[datetime | None, BeforeValidator(to_utc_datetime)] = None,
    end: Annotated[datetime | None, BeforeValidator(to_utc_datetime)] = None,
) -> HttpResponse:
    assert settings.ZILENCER_ENABLED
    server = RemoteZulipServer.objects.get(id=remote_server_id)
    return do_get_chart_data(
        request,
        user_profile,
        server=server,
        remote=True,
        remote_realm_id=remote_realm_id,
        chart_name=chart_name,
        min_length=min_length,
        start=start,
        end=end,
    )


@require_server_admin
def stats_for_installation(request: HttpRequest) -> HttpResponse:
    assert request.user.is_authenticated
    return render_stats(request, "/installation", None, title="installation")


@require_server_admin
def stats_for_remote_installation(request: HttpRequest, remote_server_id: int) -> HttpResponse:
    assert settings.ZILENCER_ENABLED
    server = RemoteZulipServer.objects.get(id=remote_server_id)
    return render_stats(
        request,
        f"/remote/{server.id}/installation",
        None,
        title=f"remote installation {server.hostname}",
    )


@require_server_admin_api
@typed_endpoint
def get_chart_data_for_installation(
    request: HttpRequest,
    user_profile: UserProfile,
    /,
    *,
    chart_name: str,
    min_length: Json[NonNegativeInt] | None = None,
    start: Annotated[datetime | None, BeforeValidator(to_utc_datetime)] = None,
    end: Annotated[datetime | None, BeforeValidator(to_utc_datetime)] = None,
) -> HttpResponse:
    return do_get_chart_data(
        request,
        user_profile,
        for_installation=True,
        chart_name=chart_name,
        min_length=min_length,
        start=start,
        end=end,
    )


@require_server_admin_api
@typed_endpoint
def get_chart_data_for_remote_installation(
    request: HttpRequest,
    user_profile: UserProfile,
    /,
    *,
    remote_server_id: PathOnly[int],
    chart_name: str,
    min_length: Json[NonNegativeInt] | None = None,
    start: Annotated[datetime | None, BeforeValidator(to_utc_datetime)] = None,
    end: Annotated[datetime | None, BeforeValidator(to_utc_datetime)] = None,
) -> HttpResponse:
    assert settings.ZILENCER_ENABLED
    server = RemoteZulipServer.objects.get(id=remote_server_id)
    return do_get_chart_data(
        request,
        user_profile,
        for_installation=True,
        remote=True,
        server=server,
        chart_name=chart_name,
        min_length=min_length,
        start=start,
        end=end,
    )


@require_non_guest_user
@typed_endpoint
def get_chart_data(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    chart_name: str,
    min_length: Json[NonNegativeInt] | None = None,
    start: Annotated[datetime | None, BeforeValidator(to_utc_datetime)] = None,
    end: Annotated[datetime | None, BeforeValidator(to_utc_datetime)] = None,
) -> HttpResponse:
    return do_get_chart_data(
        request,
        user_profile,
        chart_name=chart_name,
        min_length=min_length,
        start=start,
        end=end,
    )


def _chart_display_epoch_seconds(end_times: list[datetime]) -> list[int]:
    if (
        _rust_truncate_chart_timestamp_display is not None
        and type(end_times) is list
        and all(type(value) is datetime and value.tzinfo is timezone.utc for value in end_times)
    ):
        prepared = [value.timestamp() for value in end_times]
        native = _rust_truncate_chart_timestamp_display(prepared)
        return [int(value) for value in prepared] if native is None else native
    return [int(end_time.timestamp()) for end_time in end_times]


def _chart_time_in_microseconds(value: datetime) -> int:
    elapsed = value - _CHART_EPOCH
    return (elapsed.days * 86400 + elapsed.seconds) * 1_000_000 + elapsed.microseconds


def _chart_time_range(
    start: datetime, end: datetime, frequency: str, min_length: int | None
) -> list[datetime]:
    if (
        _plan_analytics_time_buckets is not None
        and type(start) is datetime
        and type(end) is datetime
        and start.tzinfo is timezone.utc
        and end.tzinfo is timezone.utc
        and type(frequency) is str
        and frequency in (CountStat.HOUR, CountStat.DAY)
        and (min_length is None or type(min_length) is int)
    ):
        step = _CHART_HOUR_MICROSECONDS if frequency == CountStat.HOUR else _CHART_DAY_MICROSECONDS
        native = _plan_analytics_time_buckets(
            _chart_time_in_microseconds(start), _chart_time_in_microseconds(end), step, min_length
        )
        if native is not None:
            first_us, count, step_us = native
            if count == 0:
                return []
            times = [_CHART_EPOCH + timedelta(microseconds=first_us)]
            increment = timedelta(microseconds=step_us)
            for _ in range(1, count):
                times.append(times[-1] + increment)
            return times

    return time_range(start, end, frequency, min_length)


@require_non_guest_user
def do_get_chart_data(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    # Common parameters supported by all stats endpoints.
    chart_name: str,
    min_length: NonNegativeInt | None = None,
    start: datetime | None = None,
    end: datetime | None = None,
    # The following parameters are only used by wrapping functions for
    # various contexts; the callers are responsible for validating them.
    realm: Realm | None = None,
    for_installation: bool = False,
    remote: bool = False,
    remote_realm_id: int | None = None,
    server: Optional["RemoteZulipServer"] = None,
    stream: Stream | None = None,
) -> HttpResponse:
    TableType: TypeAlias = (
        type["RemoteInstallationCount"]
        | type[InstallationCount]
        | type["RemoteRealmCount"]
        | type[RealmCount]
    )
    if for_installation:
        if remote:
            assert settings.ZILENCER_ENABLED
            aggregate_table: TableType = RemoteInstallationCount
            assert server is not None
        else:
            aggregate_table = InstallationCount
    else:
        if remote:
            assert settings.ZILENCER_ENABLED
            aggregate_table = RemoteRealmCount
            assert server is not None
            assert remote_realm_id is not None
        else:
            aggregate_table = RealmCount

    tables: (
        tuple[TableType] | tuple[TableType, type[UserCount]] | tuple[TableType, type[StreamCount]]
    )

    definition = _chart_definition(chart_name)
    if definition is None:
        raise JsonableError(_("Unknown chart name: {chart_name}").format(chart_name=chart_name))
    family, label_order, include_empty_subgroups, series = definition
    if family == "stream":
        if stream is None:
            raise JsonableError(
                _("Missing channel for chart: {chart_name}").format(chart_name=chart_name)
            )
        tables = (aggregate_table, StreamCount)
    elif family == "user":
        tables = (aggregate_table, UserCount)
    else:
        tables = (aggregate_table,)

    stats = [COUNT_STATS[key] for key, _labels in series]
    subgroup_to_label = {
        stat: dict(labels) for stat, (_key, labels) in zip(stats, series, strict=True)
    }
    labels_sort_function: Callable[[dict[str, Any]], list[str]] | None = None
    if label_order == "localized_totals":
        subgroup_to_label[stats[0]] = {
            "public_stream": _("Public channels"),
            "private_stream": _("Private channels"),
            "private_message": _("Direct messages"),
            "huddle_message": _("Group direct messages"),
        }
        labels_sort_function = lambda data: sort_by_totals(data["everyone"])
    elif label_order == "clients":
        # These labels are further rewritten by client_label_map.
        subgroup_to_label[stats[0]] = {
            str(id): name for id, name in Client.objects.values_list("id", "name")
        }
        labels_sort_function = sort_client_labels

    # Most likely someone using our API endpoint. The /stats page does not
    # pass a start or end in its requests.
    if start is not None:
        start = convert_to_UTC(start)
    if end is not None:
        end = convert_to_UTC(end)
    if start is not None and end is not None and start > end:
        raise JsonableError(
            _("Start time is later than end time. Start: {start}, End: {end}").format(
                start=start,
                end=end,
            )
        )

    if realm is None:
        # Note that this value is invalid for Remote tables; be
        # careful not to access it in those code paths.
        realm = user_profile.realm

    if remote:
        # For remote servers, we don't have fillstate data, and thus
        # should simply use the first and last data points for the
        # table.
        assert server is not None
        assert aggregate_table is RemoteInstallationCount or aggregate_table is RemoteRealmCount
        if not aggregate_table.objects.filter(server=server).exists():
            raise JsonableError(
                _("No analytics data available. Please contact your server administrator.")
            )
        if start is None:
            first = aggregate_table.objects.filter(server=server).order_by("remote_id").first()
            assert first is not None
            start = first.end_time
        if end is None:
            last = aggregate_table.objects.filter(server=server).order_by("remote_id").last()
            assert last is not None
            end = last.end_time
    else:
        # Otherwise, we can use tables on the current server to
        # determine a nice range, and some additional validation.
        if start is None:
            if for_installation:
                start = installation_epoch()
            else:
                start = realm.date_created
        if end is None:
            end = max(
                stat.last_successful_fill() or datetime.min.replace(tzinfo=timezone.utc)
                for stat in stats
            )

        if start > end and (timezone_now() - start > MAX_TIME_FOR_FULL_ANALYTICS_GENERATION):
            logging.warning(
                "User from realm %s attempted to access /stats, but the computed "
                "start time: %s (creation of realm or installation) is later than the computed "
                "end time: %s (last successful analytics update). Is the "
                "analytics cron job running?",
                realm.string_id,
                start,
                end,
            )
            raise JsonableError(
                _("No analytics data available. Please contact your server administrator.")
            )

    assert len({stat.frequency for stat in stats}) == 1
    end_times = _chart_time_range(start, end, stats[0].frequency, min_length)
    data: dict[str, Any] = {
        "end_times": _chart_display_epoch_seconds(end_times),
        "frequency": stats[0].frequency,
    }

    aggregation_level = {
        InstallationCount: "everyone",
        RealmCount: "everyone",
        UserCount: "user",
        StreamCount: "everyone",
    }
    if settings.ZILENCER_ENABLED:
        aggregation_level[RemoteInstallationCount] = "everyone"
        aggregation_level[RemoteRealmCount] = "everyone"

    # -1 is a placeholder value, since there is no relevant filtering on InstallationCount
    id_value = {
        InstallationCount: -1,
        RealmCount: realm.id,
        UserCount: user_profile.id,
    }
    if stream is not None:
        id_value[StreamCount] = stream.id

    if settings.ZILENCER_ENABLED:
        if server is not None:
            id_value[RemoteInstallationCount] = server.id
        # TODO: RemoteRealmCount logic doesn't correctly handle
        # filtering by server_id as well.
        if remote_realm_id is not None:
            id_value[RemoteRealmCount] = remote_realm_id

    def table_series(table: type[BaseCount]) -> Iterator[dict[str, list[int]]]:
        for stat in stats:
            yield get_time_series_by_subgroup(
                stat,
                table,
                id_value[table],
                end_times,
                subgroup_to_label[stat],
                include_empty_subgroups,
            )

    _fill_chart_payload(
        data,
        ((aggregation_level[table], table_series(table)) for table in tables),
        labels_sort_function,
    )
    return json_success(request, data=data)


def sort_by_totals(value_arrays: dict[str, list[int]]) -> list[str]:
    if _order_analytics_chart_totals is not None:
        native = _order_analytics_chart_totals(value_arrays)
        if native is not None:
            return native

    totals = sorted(((sum(values), label) for label, values in value_arrays.items()), reverse=True)
    return [label for total, label in totals]


# For any given user, we want to show a fixed set of clients in the chart,
# regardless of the time aggregation or whether we're looking at realm or
# user data. This fixed set ideally includes the clients most important in
# understanding the realm's traffic and the user's traffic. This function
# tries to rank the clients so that taking the first N elements of the
# sorted list has a reasonable chance of doing so.
def sort_client_labels(data: dict[str, dict[str, list[int]]]) -> list[str]:
    if (
        _order_analytics_chart_clients is not None
        and type(data) is dict
        and all(type(key) is str for key in data)
        and "everyone" in data
        and "user" in data
    ):
        native = _order_analytics_chart_clients(data["everyone"], data["user"])
        if native is not None:
            return native

    realm_order = sort_by_totals(data["everyone"])
    user_order = sort_by_totals(data["user"])
    label_sort_values: dict[str, float] = {label: i for i, label in enumerate(realm_order)}
    for i, label in enumerate(user_order):
        label_sort_values[label] = min(i - 0.1, label_sort_values.get(label, i))
    return [label for label, sort_value in sorted(label_sort_values.items(), key=lambda x: x[1])]


CountT = TypeVar("CountT", bound=BaseCount)


def table_filtered_to_id(table: type[CountT], key_id: int) -> QuerySet[CountT]:
    if table == RealmCount:
        return table._default_manager.filter(realm_id=key_id)
    elif table == UserCount:
        return table._default_manager.filter(user_id=key_id)
    elif table == StreamCount:
        return table._default_manager.filter(stream_id=key_id)
    elif table == InstallationCount:
        return table._default_manager.all()
    elif settings.ZILENCER_ENABLED and table == RemoteInstallationCount:
        return table._default_manager.filter(server_id=key_id)
    elif settings.ZILENCER_ENABLED and table == RemoteRealmCount:
        return table._default_manager.filter(realm_id=key_id)
    else:
        raise AssertionError(f"Unknown table: {table}")


def client_label_map(name: str) -> str:
    if name == "website":
        return "Web app"
    if name.startswith("desktop app"):
        return "Old desktop app"
    if name == "ZulipElectron":
        return "Desktop app"
    if name == "ZulipTerminal":
        return "Terminal app"
    if name == "ZulipAndroid":
        return "Ancient Android app"
    if name == "ZulipiOS":
        return "Ancient iOS app"
    if name == "ZulipMobile":
        return "Old mobile app (React Native)"
    if name in ["ZulipFlutter", "ZulipMobile/flutter"]:
        return "Mobile app (Flutter)"
    if name in ["ZulipPython", "API: Python"]:
        return "Python API"
    if name.startswith("Zulip") and name.endswith("Webhook"):
        return name.removeprefix("Zulip").removesuffix("Webhook") + " webhook"
    return name


def _client_series_stable_labels() -> dict[str, str]:
    # Pass Python's existing fixed label objects, including the empty webhook
    # prefix case, so Rust can keep the identity of the first key in a collision.
    clients = (
        "website",
        "desktop app",
        "ZulipElectron",
        "ZulipTerminal",
        "ZulipAndroid",
        "ZulipiOS",
        "ZulipMobile",
        "ZulipFlutter",
        "ZulipPython",
        "ZulipWebhook",
    )
    return {label: label for label in map(client_label_map, clients)}


_rust_client_series_stable_labels = (
    _client_series_stable_labels() if _rewrite_analytics_client_series is not None else {}
)


def rewrite_client_arrays(value_arrays: dict[str, list[int]]) -> dict[str, list[int]]:
    if _rewrite_analytics_client_series is not None:
        native = _rewrite_analytics_client_series(value_arrays, _rust_client_series_stable_labels)
        if native is not None:
            return native

    mapped_arrays: dict[str, list[int]] = {}
    for label, array in value_arrays.items():
        mapped_label = client_label_map(label)
        if mapped_label in mapped_arrays:
            for i in range(len(array)):
                mapped_arrays[mapped_label][i] += array[i]
        else:
            mapped_arrays[mapped_label] = array.copy()
    return mapped_arrays


def _project_grouped_chart_rows(
    value_dicts: dict[str | None, dict[datetime, int]],
    end_times: list[datetime],
    subgroup_to_label: dict[str | None, str],
    include_empty_subgroups: bool,
) -> dict[str, list[int]] | None:
    if (
        _project_analytics_subgroup_series is None
        or type(subgroup_to_label) is not dict
        or type(end_times) is not list
        or type(include_empty_subgroups) is not bool
    ):
        return None

    # Convert only exact UTC datetimes: the scalar token has the same
    # equality as these original Python keys, with no rounding or conversion.
    if any(type(value) is not datetime or value.tzinfo is not timezone.utc for value in end_times):
        return None
    # Avoid custom equality/hashing before applying the original eligibility rule.
    if any(group is not None and type(group) is not str for group in value_dicts):
        return None
    if any(
        (group is not None and type(group) is not str) or type(label) is not str
        for group, label in subgroup_to_label.items()
    ):
        return None
    eligible_labels = [
        (group, label)
        for group, label in subgroup_to_label.items()
        if group in value_dicts or include_empty_subgroups
    ]
    points = []
    for group, _label in eligible_labels:
        for end_time, count in value_dicts.get(group, {}).items():
            if type(end_time) is not datetime or end_time.tzinfo is not timezone.utc:
                return None
            if type(count) is not int:
                return None
            points.append((group, _chart_time_in_microseconds(end_time), count))
    times = [_chart_time_in_microseconds(end_time) for end_time in end_times]
    return _project_analytics_subgroup_series(points, times, eligible_labels)


def _store_unusual_analytics_count_row(
    groups: dict[str | None, dict[datetime, int]], row: tuple[str | None, datetime, int]
) -> None:
    subgroup, end_time, value = row
    groups[subgroup][end_time] = value


def get_time_series_by_subgroup(
    stat: CountStat,
    table: type[BaseCount],
    key_id: int,
    end_times: list[datetime],
    subgroup_to_label: dict[str | None, str],
    include_empty_subgroups: bool,
) -> dict[str, list[int]]:
    queryset = (
        table_filtered_to_id(table, key_id)
        .filter(property=stat.property)
        .values_list("subgroup", "end_time", "value")
    )
    value_dicts: dict[str | None, dict[datetime, int]] = defaultdict(lambda: defaultdict(int))
    if _group_prepared_analytics_rows is not None:
        _group_prepared_analytics_rows(queryset, value_dicts, _store_unusual_analytics_count_row)
    else:
        for subgroup, end_time, value in queryset:
            value_dicts[subgroup][end_time] = value
    value_arrays = _project_grouped_chart_rows(
        value_dicts, end_times, subgroup_to_label, include_empty_subgroups
    )
    if value_arrays is None:
        value_arrays = {}
        for subgroup, label in subgroup_to_label.items():
            if (subgroup in value_dicts) or include_empty_subgroups:
                value_arrays[label] = [value_dicts[subgroup][end_time] for end_time in end_times]

    if stat == COUNT_STATS["messages_sent:client:day"]:
        # HACK: We rewrite these arrays to collapse the Client objects
        # with similar names into a single sum, and generally give
        # them better names
        return rewrite_client_arrays(value_arrays)
    return value_arrays

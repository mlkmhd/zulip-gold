# Webhooks for external integrations.
import re
from datetime import datetime

from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.exceptions import UnsupportedWebhookEventTypeError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.timestamp import datetime_to_global_time
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_int, check_none_or, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

try:
    _rust_updown_duration = load_native_contract(
        "ZULIP_RUST_UPDOWN_DURATION_DISPLAY", "UPDOWN_DURATION_DISPLAY_API"
    )
except ImportError:
    _rust_updown_duration = None

_rust_format_updown_duration_display = getattr(
    _rust_updown_duration, "format_updown_duration_display", None
)

_rust_render_updown_recovery = getattr(
    _rust_updown_duration, "render_prepared_updown_recovery", None
)
_rust_render_updown_outage = getattr(_rust_updown_duration, "render_prepared_updown_outage", None)

TOPIC_TEMPLATE = "{service_url}"


def send_message_for_event(
    request: HttpRequest, user_profile: UserProfile, event: WildValue
) -> None:
    event_type = get_event_type(event)
    topic_name = TOPIC_TEMPLATE.format(service_url=event["check"]["url"].tame(check_string))
    body = EVENT_TYPE_BODY_MAPPER[event_type](event)
    check_send_webhook_message(request, user_profile, topic_name, body, event_type)


def get_body_for_up_event(event: WildValue) -> str:
    event_downtime = event["downtime"]
    recovered = bool(event_downtime["started_at"].tame(check_none_or(check_string)))
    string_date = ""
    if recovered:
        duration = event_downtime["duration"].tame(check_none_or(check_int))
        if duration:
            string_date = get_time_string_based_on_duration(duration)
    return _render_recovery(recovered, string_date)


def _render_recovery(recovered: bool, string_date: str) -> str:
    if callable(_rust_render_updown_recovery):
        rendered = _rust_render_updown_recovery(recovered, string_date)
        if isinstance(rendered, str):
            return rendered
    if not recovered:
        return "Service is `up`."
    if string_date:
        return f"Service is `up` again after {string_date}."
    return "Service is `up` again."


def get_time_string_based_on_duration(duration: int) -> str:
    if (
        callable(_rust_format_updown_duration_display)
        and add_time_part_to_string_date_if_needed is _python_add_updown_time_part
    ):
        native = _rust_format_updown_duration_display(duration)
        if type(native) is str:
            return native

    days, reminder = divmod(duration, 86400)
    hours, reminder = divmod(reminder, 3600)
    minutes, seconds = divmod(reminder, 60)

    string_date = ""
    string_date += add_time_part_to_string_date_if_needed(days, "day")
    string_date += add_time_part_to_string_date_if_needed(hours, "hour")
    string_date += add_time_part_to_string_date_if_needed(minutes, "minute")
    string_date += add_time_part_to_string_date_if_needed(seconds, "second")
    return string_date.rstrip()


def add_time_part_to_string_date_if_needed(value: int, text_name: str) -> str:
    if value == 1:
        return f"1 {text_name} "
    if value > 1:
        return f"{value} {text_name}s "
    return ""


_python_add_updown_time_part = add_time_part_to_string_date_if_needed


def get_body_for_down_event(event: WildValue) -> str:
    started_at = event["downtime"]["started_at"].tame(check_string)
    dt = datetime.fromisoformat(started_at)
    pretty_started_at = datetime_to_global_time(dt)
    error = event["downtime"]["error"].tame(check_none_or(check_string))
    return _render_outage(error, pretty_started_at)


def _render_outage(error: str | None, pretty_started_at: str) -> str:
    if callable(_rust_render_updown_outage):
        rendered = _rust_render_updown_outage(error, pretty_started_at)
        if isinstance(rendered, str):
            return rendered
    return f"Service is `down`. It returned a {error} error at {pretty_started_at}."


EVENT_TYPE_BODY_MAPPER = {
    "up": get_body_for_up_event,
    "down": get_body_for_down_event,
}
ALL_EVENT_TYPES = list(EVENT_TYPE_BODY_MAPPER.keys())


@webhook_view("Updown", all_event_types=ALL_EVENT_TYPES)
@typed_endpoint
def api_updown_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    for event in payload:
        send_message_for_event(request, user_profile, event)
    return json_success(request)


def get_event_type(event: WildValue) -> str:
    event_type_match = re.match(r"check.(.*)", event["event"].tame(check_string))
    if event_type_match:
        event_type = event_type_match.group(1)
        if event_type in EVENT_TYPE_BODY_MAPPER:
            return event_type
    raise UnsupportedWebhookEventTypeError(event["event"].tame(check_string))

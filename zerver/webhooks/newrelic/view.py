# Webhooks for external integrations.

from django.core.exceptions import ValidationError
from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.timestamp import datetime_to_global_time, timestamp_to_datetime
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import (
    WildValue,
    check_float,
    check_int,
    check_list,
    check_none_or,
    check_string,
    check_string_in,
    check_union,
)
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

MISSING_FIELDS_NOTIFICATION = """
:danger: A New Relic [incident]({url}) updated

**Warning**: Unable to use the default notification format because at least one expected field was missing from the incident payload. See [New Relic integration documentation](/integrations/newrelic).

**Missing fields**: {formatted_missing_fields}
"""

NOTIFICATION_TEMPLATE = """
{priority_symbol} **[{title}]({incident_url})**

```quote
**Priority**: {priority}
**State**: {state}
**Updated at**: {time_updated}
{owner}
```

```spoiler :file: Incident details
{details}
```
"""

NOTIFICATION_DETAILS = """
- **Alert policies**: {alert_policy}
- **Conditions**: {conditions}
- **Total incidents**: {total_incidents}
- **Incident created at**: {time_created}
"""

ALL_EVENT_TYPES = ["CREATED", "ACTIVATED", "CLOSED"]

PRIORITIES = {
    "CRITICAL": ":red_circle:",
    "HIGH": ":orange_circle:",
    "MEDIUM": ":yellow:",
    "LOW": ":blue_circle:",
}

DEFAULT_NEWRELIC_URL = "https://one.newrelic.com/alerts-ai"


EXPECTED_FIELDS = [
    "issueUrl",
    "title",
    "priority",
    "totalIncidents",
    "state",
    "createdAt",
    "updatedAt",
    "alertPolicyNames",
    "alertConditionNames",
]


try:
    _rust_newrelic_display_list = load_native_contract(
        "ZULIP_RUST_NEWRELIC_DISPLAY_LIST", "NEWRELIC_DISPLAY_LIST_API"
    )
except ImportError:
    _rust_newrelic_display_list = None

_rust_join_newrelic_display_list = getattr(
    _rust_newrelic_display_list, "join_newrelic_display_list", None
)

_rust_render_newrelic_notice = getattr(
    _rust_newrelic_display_list, "render_prepared_newrelic_notice", None
)

NOTICE_TEMPLATES = {
    "missing": MISSING_FIELDS_NOTIFICATION,
    "details": NOTIFICATION_DETAILS,
    "incident": NOTIFICATION_TEMPLATE,
}


def _render_notice(kind: str, fields: dict[str, str]) -> str:
    if callable(_rust_render_newrelic_notice):
        rendered = _rust_render_newrelic_notice(kind, fields)
        if isinstance(rendered, str):
            return rendered
    return NOTICE_TEMPLATES[kind].format(**fields)


def _join_newrelic_display_list(values: list[str]) -> str:
    if type(values) is list and callable(_rust_join_newrelic_display_list):
        rendered = _rust_join_newrelic_display_list(values)
        if type(rendered) is str:
            return rendered
    return ", ".join(values)


def get_timestamp_string(payload: WildValue, field: str) -> str:
    unix_time = payload[field].tame(check_int)
    return datetime_to_global_time(timestamp_to_datetime(unix_time / 1000))


def parse_payload(payload: WildValue) -> dict[str, str]:
    priority = payload["priority"].tame(check_string_in(PRIORITIES.keys()))
    priority_symbol = PRIORITIES.get(priority, ":alert:")
    conditions_list = payload.get("alertConditionNames", ["Unknown condition"]).tame(
        check_list(check_string)
    )
    conditions = _join_newrelic_display_list([f"`{c}`" for c in conditions_list])
    policy_list = payload.get("alertPolicyNames", ["Unknown policy"]).tame(check_list(check_string))
    alert_policy = _join_newrelic_display_list([f"`{p}`" for p in policy_list])

    owner = payload.get("owner").tame(check_none_or(check_string))
    acknowledged = ""
    if owner and owner != "N/A":
        acknowledged = f"**Acknowledged by**: {owner}"

    message_context: dict[str, str] = {
        "title": payload["title"].tame(check_string),
        "incident_url": payload.get("issueUrl", DEFAULT_NEWRELIC_URL).tame(check_string),
        "total_incidents": str(payload["totalIncidents"].tame(check_int)),
        "state": payload["state"].tame(check_string_in(ALL_EVENT_TYPES)),
        "time_created": get_timestamp_string(payload, "createdAt"),
        "time_updated": get_timestamp_string(payload, "updatedAt"),
        "priority": priority,
        "priority_symbol": priority_symbol,
        "conditions": conditions,
        "alert_policy": alert_policy,
        "owner": acknowledged,
    }

    return message_context


def format_zulip_custom_fields(payload: WildValue) -> str:
    body_custom_field_detail: str = ""
    zulip_custom_fields = payload.get("zulipCustomFields", {})

    for key, value in zulip_custom_fields.items():
        custom_field_name = key.capitalize()
        try:
            details = value.tame(
                check_none_or(
                    check_union(
                        [
                            check_int,
                            check_float,
                            check_string,
                            check_list(
                                check_none_or(check_union([check_int, check_float, check_string]))
                            ),
                        ]
                    )
                )
            )
            if isinstance(details, list):
                custom_field_detail = _join_newrelic_display_list(
                    [f"{detail}" for detail in details]
                )
            else:
                custom_field_detail = f"{details}"

            custom_field_message = f"- **{custom_field_name}**: {custom_field_detail}\n"
            body_custom_field_detail += custom_field_message
        except ValidationError:
            invalid_field_message = (
                f"- **{custom_field_name}**: *Value is not a supported data type*\n"
            )
            body_custom_field_detail += invalid_field_message
    return body_custom_field_detail


def check_for_expected_fields(payload: WildValue) -> list[str]:
    return [key for key in EXPECTED_FIELDS if key not in payload]


@webhook_view("NewRelic", all_event_types=ALL_EVENT_TYPES)
@typed_endpoint
def api_newrelic_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    missing_fields = check_for_expected_fields(payload)
    if missing_fields:
        formatted_missing_fields = ", ".join([f"`{fields}`" for fields in missing_fields])
        content = _render_notice(
            "missing",
            {"url": DEFAULT_NEWRELIC_URL, "formatted_missing_fields": formatted_missing_fields},
        )
        topic = "New Relic incident alerts"
        check_send_webhook_message(request, user_profile, topic, content, complete_event_type=None)
        return json_success(request)

    message_context = parse_payload(payload)
    incident_details = _render_notice("details", message_context)
    incident_details += format_zulip_custom_fields(payload)
    content = _render_notice("incident", dict(message_context, details=incident_details))
    topic = message_context["title"]
    check_send_webhook_message(request, user_profile, topic, content, message_context["state"])
    return json_success(request)

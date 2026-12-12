import regex as re
from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.exceptions import UnsupportedWebhookEventTypeError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

ALL_EVENT_TYPES: list[str] = [
    "project:created",
    "project:updated",
    "work_package:created",
    "work_package:updated",
    "time_entry:created",
    "attachment:created",
]

PROJECT_MESSAGE_TEMPLATE = "Project **{name}** was {action}{parent_project_message}."

WORK_PACKAGE_MESSAGE_TEMPLATE = (
    "**{subject}** (work package **{type}**) was {action} by **{author}**."
)

ATTACHMENT_MESSAGE_TEMPLATE = "**{author}** uploaded **{filename}** in **{container_name}**."

TIME_ENTRY_MESSAGE_TEMPLATE = "**{user}** logged {duration_message}{parent_message}."


try:
    _rust_openproject_duration_display = load_native_contract(
        "ZULIP_RUST_OPENPROJECT_DURATION_DISPLAY", "OPENPROJECT_DURATION_DISPLAY_API"
    )
except ImportError:
    _rust_openproject_duration_display = None

_rust_format_openproject_duration_part = getattr(
    _rust_openproject_duration_display, "format_openproject_duration_part", None
)
_rust_join_openproject_duration_parts = getattr(
    _rust_openproject_duration_display, "join_openproject_duration_parts", None
)


_openproject_notice = load_native_contract(
    "ZULIP_RUST_OPENPROJECT_NOTICE", "OPENPROJECT_NOTICE_API"
)
_render_prepared_openproject_notice = getattr(
    _openproject_notice, "render_prepared_openproject_notice", None
)


def render_notice(variant: str, template: str, **fields: str) -> str:
    if callable(_render_prepared_openproject_notice):
        rendered = _render_prepared_openproject_notice(variant, fields)
        if isinstance(rendered, str):
            return rendered
    return template.format(**fields)


def _format_openproject_duration_part(amount: int, label: str) -> str:
    if callable(_rust_format_openproject_duration_part):
        rendered = _rust_format_openproject_duration_part(amount, label)
        if type(rendered) is str:
            return rendered
    return f"{amount} {label}"


def format_duration(iso_duration: str) -> str:
    duration = re.fullmatch(
        r"P(?:(?P<days>\d+)D)?(?:T(?:(?P<hours>\d+)H)?(?:(?P<minutes>\d+)M)?(?:(?P<seconds>\d+)S)?)?",
        iso_duration,
    )
    if duration is None:
        raise ValueError(f"Invalid ISO 8601 duration format: {iso_duration}")

    time_units = ["days", "hours", "minutes", "seconds"]
    formatted_duration = [
        _format_openproject_duration_part(
            int(duration.group(unit)), unit[:-1] if int(duration.group(unit)) == 1 else unit
        )
        for unit in time_units
        if duration.group(unit)
    ]

    if len(formatted_duration) > 1:
        if callable(_rust_join_openproject_duration_parts):
            rendered = _rust_join_openproject_duration_parts(formatted_duration)
            if type(rendered) is str:
                return rendered
        return ", ".join(formatted_duration[:-1]) + " and " + formatted_duration[-1]
    return formatted_duration[0]


@webhook_view("OpenProject", all_event_types=ALL_EVENT_TYPES)
@typed_endpoint
def api_openproject_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    event_type: str = payload["action"].tame(check_string)
    item, action = event_type.split(":")
    action_data: WildValue = payload[item]

    if item == "project":
        parent_project_message: str = ""
        parent_project: str = (
            action_data.get("_embedded", {}).get("parent", {}).get("name", "").tame(check_string)
        )
        if parent_project and action == "created":
            parent_project_message = f" as a sub-project of **{parent_project}**"
        message = render_notice(
            "project",
            PROJECT_MESSAGE_TEMPLATE,
            name=action_data["name"].tame(check_string),
            action=action,
            parent_project_message=parent_project_message,
        )
        topic = action_data["name"].tame(check_string)
    elif item == "work_package":
        message = render_notice(
            "work_package",
            WORK_PACKAGE_MESSAGE_TEMPLATE,
            subject=action_data["subject"].tame(check_string),
            type=action_data["_embedded"]["type"]["name"].tame(check_string),
            action=action,
            author=action_data["_embedded"]["author"]["name"].tame(check_string),
        )
        topic = action_data["_embedded"]["project"]["name"].tame(check_string)
    elif item == "attachment":
        message = render_notice(
            "attachment",
            ATTACHMENT_MESSAGE_TEMPLATE,
            filename=action_data["fileName"].tame(check_string),
            author=action_data["_embedded"]["author"]["name"].tame(check_string),
            container_name=action_data["_embedded"]["container"]["subject"].tame(check_string),
        )
        topic = action_data["_embedded"]["container"]["_links"]["project"]["title"].tame(
            check_string
        )
    elif item == "time_entry":
        parent_message: str = (
            f" on **{action_data['_embedded']['project']['name'].tame(check_string)}**"
        )
        workpackage: str = (
            action_data.get("_embedded", {})
            .get("workPackage", {})
            .get("subject", "")
            .tame(check_string)
        )
        if workpackage:
            parent_message = f" on **{workpackage}**"

        try:
            formatted_duration = format_duration(action_data["hours"].tame(check_string))
            duration_message = f"**{formatted_duration}**"
        except ValueError:
            duration_message = "a time entry"

        message = render_notice(
            "time_entry",
            TIME_ENTRY_MESSAGE_TEMPLATE,
            duration_message=duration_message,
            user=action_data["_embedded"]["user"]["name"].tame(check_string),
            parent_message=parent_message,
        )
        topic = action_data["_embedded"]["project"]["name"].tame(check_string)
    else:
        raise UnsupportedWebhookEventTypeError(event_type)

    check_send_webhook_message(request, user_profile, topic, message, event_type)
    return json_success(request)

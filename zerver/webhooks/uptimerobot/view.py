from django.core.exceptions import ValidationError
from django.http import HttpRequest, HttpResponse
from django.utils.translation import gettext as _

from zerver.actions.message_send import send_rate_limited_pm_notification_to_bot_owner
from zerver.decorator import webhook_view
from zerver.lib.exceptions import JsonableError, UnsupportedWebhookEventTypeError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.send_email import FromAddress
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

MISCONFIGURED_PAYLOAD_ERROR_MESSAGE = """
Hi there! Your bot {bot_name} just received a UptimeRobot payload that is missing
some data that Zulip requires. This usually indicates a configuration issue
in your UptimeRobot webhook settings. Please make sure that you set the required parameters
when configuring the UptimeRobot webhook. Contact {support_email} if you
need further help!
"""

UPTIMEROBOT_TOPIC_TEMPLATE = "{monitor_friendly_name}"
UPTIMEROBOT_MESSAGE_UP_TEMPLATE = """
{monitor_friendly_name} ({monitor_url}) is back UP ({alert_details}).
It was down for {alert_friendly_duration}.
""".strip()
UPTIMEROBOT_MESSAGE_DOWN_TEMPLATE = (
    "{monitor_friendly_name} ({monitor_url}) is DOWN ({alert_details})."
)
ALL_EVENT_TYPES = ["up", "down"]


_uptimerobot_display = load_native_contract(
    "ZULIP_RUST_UPTIMEROBOT_DISPLAY", "UPTIMEROBOT_DISPLAY_API"
)
_render_prepared_uptimerobot_transition = getattr(
    _uptimerobot_display, "render_prepared_uptimerobot_transition", None
)


def _render_transition(name: str, url: str, details: str, duration: str | None) -> str:
    if _render_prepared_uptimerobot_transition is not None:
        rendered = _render_prepared_uptimerobot_transition((name, url, details, duration))
        if isinstance(rendered, str):
            return rendered

    if duration is not None:
        return UPTIMEROBOT_MESSAGE_UP_TEMPLATE.format(
            monitor_friendly_name=name,
            monitor_url=url,
            alert_details=details,
            alert_friendly_duration=duration,
        )
    return UPTIMEROBOT_MESSAGE_DOWN_TEMPLATE.format(
        monitor_friendly_name=name,
        monitor_url=url,
        alert_details=details,
    )


@webhook_view("UptimeRobot", all_event_types=ALL_EVENT_TYPES)
@typed_endpoint
def api_uptimerobot_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    try:
        event, body = get_event_and_body_for_http_request(payload)
        topic_name = get_topic_for_http_request(payload)
    except ValidationError:
        message = MISCONFIGURED_PAYLOAD_ERROR_MESSAGE.format(
            bot_name=user_profile.full_name,
            support_email=FromAddress.SUPPORT,
        ).strip()
        send_rate_limited_pm_notification_to_bot_owner(user_profile, user_profile.realm, message)

        raise JsonableError(_("Invalid payload"))

    check_send_webhook_message(request, user_profile, topic_name, body, event)
    return json_success(request)


def get_topic_for_http_request(payload: WildValue) -> str:
    return UPTIMEROBOT_TOPIC_TEMPLATE.format(
        monitor_friendly_name=payload["monitor_friendly_name"].tame(check_string)
    )


def get_event_and_body_for_http_request(payload: WildValue) -> tuple[str, str]:
    alert_type = payload["alert_type_friendly_name"].tame(check_string)
    if alert_type not in ("Up", "Down"):  # nocoverage
        raise UnsupportedWebhookEventTypeError(alert_type)
    name = payload["monitor_friendly_name"].tame(check_string)
    url = payload["monitor_url"].tame(check_string)
    details = payload["alert_details"].tame(check_string)
    if alert_type == "Up":
        duration = payload["alert_friendly_duration"].tame(check_string)
        return "up", _render_transition(name, url, details, duration)
    return "down", _render_transition(name, url, details, None)

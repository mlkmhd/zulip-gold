# Webhooks for external integrations.
from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.exceptions import AnomalousWebhookPayloadError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

INCIDENT_TEMPLATE = """
**{name}**:
* State: **{state}**
* Description: {content}
""".strip()

COMPONENT_TEMPLATE = "**{name}** has changed status from **{old_status}** to **{new_status}**."

TOPIC_TEMPLATE = "{name}: {description}"

ALL_EVENT_TYPES = ["incident", "component"]


_statuspage_display = load_native_contract(
    "ZULIP_RUST_STATUSPAGE_DISPLAY", "STATUSPAGE_DISPLAY_API"
)
_render_prepared_statuspage_update = getattr(
    _statuspage_display, "render_prepared_statuspage_update", None
)


def _render_update(
    event: str, name: str, description: str, status: str, detail: str
) -> tuple[str, str]:
    if _render_prepared_statuspage_update is not None:
        rendered = _render_prepared_statuspage_update((event, name, description, status, detail))
        if rendered is not None:
            topic, body = rendered
            return topic, body

    topic = TOPIC_TEMPLATE.format(name=name, description=description)
    if event == "incident":
        return topic, INCIDENT_TEMPLATE.format(name=name, state=status, content=detail)
    return topic, COMPONENT_TEMPLATE.format(name=name, old_status=status, new_status=detail)


@webhook_view("Statuspage", all_event_types=ALL_EVENT_TYPES)
@typed_endpoint
def api_statuspage_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    if "incident" in payload:
        event = "incident"
        name = payload["incident"]["name"].tame(check_string)
        description = payload["page"]["status_description"].tame(check_string)
        status = payload["incident"]["status"].tame(check_string)
        detail = payload["incident"]["incident_updates"][0]["body"].tame(check_string)
    elif "component" in payload:
        event = "component"
        name = payload["component"]["name"].tame(check_string)
        description = payload["page"]["status_description"].tame(check_string)
        status = payload["component_update"]["old_status"].tame(check_string)
        detail = payload["component_update"]["new_status"].tame(check_string)
    else:
        raise AnomalousWebhookPayloadError

    topic_name, body = _render_update(event, name, description, status, detail)
    check_send_webhook_message(request, user_profile, topic_name, body, event)
    return json_success(request)

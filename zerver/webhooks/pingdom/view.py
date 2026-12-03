# Webhooks for external integrations.
from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.exceptions import UnsupportedWebhookEventTypeError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

PINGDOM_TOPIC_TEMPLATE = "{name} status."

MESSAGE_TEMPLATE = """
Service {service_url} changed its {type} status from {previous_state} to {current_state}:
""".strip()

DESC_TEMPLATE = """

``` quote
{description}
```
""".rstrip()

SUPPORTED_CHECK_TYPES = (
    "HTTP",
    "HTTP_CUSTOM",
    "HTTPS",
    "SMTP",
    "POP3",
    "IMAP",
    "PING",
    "DNS",
    "UDP",
    "PORT_TCP",
)

ALL_EVENT_TYPES = list(SUPPORTED_CHECK_TYPES)


_pingdom_display = load_native_contract("ZULIP_RUST_PINGDOM_DISPLAY", "PINGDOM_DISPLAY_API")
_render_prepared_pingdom_status = getattr(_pingdom_display, "render_prepared_pingdom_status", None)


def _render_status(
    service: str, check_type: str, previous: str, current: str, detail: str | None
) -> str:
    if _render_prepared_pingdom_status is not None:
        rendered = _render_prepared_pingdom_status((service, check_type, previous, current, detail))
        if isinstance(rendered, str):
            return rendered

    body = MESSAGE_TEMPLATE.format(
        service_url=service, previous_state=previous, current_state=current, type=check_type
    )
    if detail is not None:
        return body + DESC_TEMPLATE.format(description=detail)
    return f"{body[:-1]}."


@webhook_view("Pingdom", all_event_types=ALL_EVENT_TYPES)
@typed_endpoint
def api_pingdom_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    check_type = get_check_type(payload)

    if check_type in SUPPORTED_CHECK_TYPES:
        topic_name = get_topic_for_http_request(payload)
        body = get_body_for_http_request(payload)
    else:
        raise UnsupportedWebhookEventTypeError(check_type)

    check_send_webhook_message(request, user_profile, topic_name, body, check_type)
    return json_success(request)


def get_topic_for_http_request(payload: WildValue) -> str:
    return PINGDOM_TOPIC_TEMPLATE.format(name=payload["check_name"].tame(check_string))


def get_body_for_http_request(payload: WildValue) -> str:
    current_state = payload["current_state"].tame(check_string)
    previous_state = payload["previous_state"].tame(check_string)

    service = payload["check_params"]["hostname"].tame(check_string)
    check_type = get_check_type(payload)
    detail = None
    if current_state == "DOWN" and previous_state == "UP":
        detail = payload["long_description"].tame(check_string)
    return _render_status(service, check_type, previous_state, current_state, detail)


def get_check_type(payload: WildValue) -> str:
    return payload["check_type"].tame(check_string)

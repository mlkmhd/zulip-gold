# Webhooks for external integrations.
from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_int, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

CRASHLYTICS_TOPIC_TEMPLATE = "{display_id}: {title}"
CRASHLYTICS_MESSAGE_TEMPLATE = "[Issue]({url}) impacts at least {impacted_devices_count} device(s)."

CRASHLYTICS_SETUP_TOPIC_TEMPLATE = "Setup"
CRASHLYTICS_SETUP_MESSAGE_TEMPLATE = "Webhook has been successfully configured."

VERIFICATION_EVENT = "verification"


_crashlytics_display = load_native_contract(
    "ZULIP_RUST_CRASHLYTICS_DISPLAY", "CRASHLYTICS_DISPLAY_API"
)
_render_prepared_crashlytics = getattr(_crashlytics_display, "render_prepared_crashlytics", None)


def _render_issue(kind: str, number: int, value: str) -> str:
    if callable(_render_prepared_crashlytics):
        rendered = _render_prepared_crashlytics(kind, number, value)
        if isinstance(rendered, str):
            return rendered
    if kind == "topic":
        return CRASHLYTICS_TOPIC_TEMPLATE.format(display_id=number, title=value)
    assert kind == "body"
    return CRASHLYTICS_MESSAGE_TEMPLATE.format(impacted_devices_count=number, url=value)


@webhook_view("Crashlytics")
@typed_endpoint
def api_crashlytics_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    event = payload["event"].tame(check_string)
    if event == VERIFICATION_EVENT:
        topic_name = CRASHLYTICS_SETUP_TOPIC_TEMPLATE
        body = CRASHLYTICS_SETUP_MESSAGE_TEMPLATE
    else:
        issue_body = payload["payload"]
        topic_name = _render_issue(
            "topic",
            issue_body["display_id"].tame(check_int),
            issue_body["title"].tame(check_string),
        )
        body = _render_issue(
            "body",
            issue_body["impacted_devices_count"].tame(check_int),
            issue_body["url"].tame(check_string),
        )

    check_send_webhook_message(request, user_profile, topic_name, body)
    return json_success(request)

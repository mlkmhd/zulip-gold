from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

ERRBIT_TOPIC_TEMPLATE = "{project_name}"
ERRBIT_MESSAGE_TEMPLATE = '[{error_class}]({error_url}): "{error_message}" occurred.'


# Errbit uses the same prepared notification body as Airbrake.
_errbit_display = load_native_contract("ZULIP_RUST_AIRBRAKE_DISPLAY", "AIRBRAKE_DISPLAY_API")
_render_prepared_errbit = getattr(_errbit_display, "render_prepared_airbrake", None)


def _render_notice(data: dict[str, str]) -> str:
    if callable(_render_prepared_errbit):
        rendered = _render_prepared_errbit(data)
        if isinstance(rendered, str):
            return rendered
    return ERRBIT_MESSAGE_TEMPLATE.format(**data)


@webhook_view("Errbit")
@typed_endpoint
def api_errbit_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    topic_name = get_topic(payload)
    body = get_body(payload)
    check_send_webhook_message(request, user_profile, topic_name, body)
    return json_success(request)


def get_topic(payload: WildValue) -> str:
    project = payload["problem"]["app_name"].tame(check_string)
    project += " / " + payload["problem"]["environment"].tame(check_string)
    return ERRBIT_TOPIC_TEMPLATE.format(project_name=project)


def get_body(payload: WildValue) -> str:
    data = {
        "error_url": payload["problem"]["url"].tame(check_string),
        "error_class": payload["problem"]["error_class"].tame(check_string),
        "error_message": payload["problem"]["message"].tame(check_string),
    }
    return _render_notice(data)

from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.exceptions import UnsupportedWebhookEventTypeError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_string
from zerver.lib.webhooks.common import (
    check_send_webhook_message,
    default_fixture_to_headers,
    get_event_header,
)
from zerver.models import UserProfile

ALL_EVENT_TYPES = [
    "deploy_failed",
    "deploy_locked",
    "deploy_unlocked",
    "deploy_building",
    "deploy_created",
]

fixture_to_headers = default_fixture_to_headers("HTTP_X_NETLIFY_EVENT")

_netlify_display = load_native_contract("ZULIP_RUST_NETLIFY_DISPLAY", "NETLIFY_DISPLAY_API")
_render_prepared_netlify_lock_notice = getattr(
    _netlify_display, "render_prepared_netlify_lock_notice", None
)


def render_deploy_notice(
    event: str,
    message_template: str,
    *,
    build_name: str,
    build_url: str,
    branch_name: str,
    state: str,
) -> str:
    if event in ("deploy_locked", "deploy_unlocked") and callable(
        _render_prepared_netlify_lock_notice
    ):
        rendered = _render_prepared_netlify_lock_notice(
            build_name, build_url, branch_name, event == "deploy_locked"
        )
        if isinstance(rendered, str):
            return rendered
    return message_template.format(
        build_name=build_name,
        build_url=build_url,
        branch_name=branch_name,
        state=state,
    )


@webhook_view("Netlify", all_event_types=ALL_EVENT_TYPES)
@typed_endpoint
def api_netlify_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    message_template, event = get_template(request, payload)

    body = render_deploy_notice(
        event,
        message_template,
        build_name=payload["name"].tame(check_string),
        build_url=payload["url"].tame(check_string),
        branch_name=payload["branch"].tame(check_string),
        state=payload["state"].tame(check_string),
    )

    topic_name = "{topic}".format(topic=payload["branch"].tame(check_string))

    check_send_webhook_message(request, user_profile, topic_name, body, event)

    return json_success(request)


def get_template(request: HttpRequest, payload: WildValue) -> tuple[str, str]:
    message_template = "The build [{build_name}]({build_url}) on branch {branch_name} "
    event = get_event_header(request, "X-Netlify-Event", "Netlify")

    if event == "deploy_failed":
        message_template += payload["error_message"].tame(check_string)
    elif event == "deploy_locked":
        message_template += "is now locked."
    elif event == "deploy_unlocked":
        message_template += "is now unlocked."
    elif event in ALL_EVENT_TYPES:
        message_template += "is now {state}.".format(state=payload["state"].tame(check_string))
    else:
        raise UnsupportedWebhookEventTypeError(event)

    return message_template, event

# Webhooks for external integrations.
from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

CODESHIP_TOPIC_TEMPLATE = "{project_name}"
CODESHIP_MESSAGE_TEMPLATE = (
    "[Build]({build_url}) triggered by {committer} on {branch} branch {status}."
)

CODESHIP_DEFAULT_STATUS = "has {status} status"
CODESHIP_STATUS_MAPPER = {
    "testing": "started",
    "error": "failed",
    "success": "succeeded",
}


_codeship_display = load_native_contract("ZULIP_RUST_CODESHIP_DISPLAY", "CODESHIP_DISPLAY_API")
_render_prepared_codeship = getattr(_codeship_display, "render_prepared_codeship", None)


def _render_build_notice(build_url: str, committer: str, branch: str, status: str) -> str:
    if _render_prepared_codeship is not None:
        rendered = _render_prepared_codeship(build_url, committer, branch, status)
        if isinstance(rendered, str):
            return rendered
    return CODESHIP_MESSAGE_TEMPLATE.format(
        build_url=build_url,
        committer=committer,
        branch=branch,
        status=CODESHIP_STATUS_MAPPER.get(status, CODESHIP_DEFAULT_STATUS.format(status=status)),
    )


@webhook_view("Codeship")
@typed_endpoint
def api_codeship_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    payload = payload["build"]
    topic_name = get_topic_for_http_request(payload)
    body = get_body_for_http_request(payload)

    check_send_webhook_message(request, user_profile, topic_name, body)
    return json_success(request)


def get_topic_for_http_request(payload: WildValue) -> str:
    return CODESHIP_TOPIC_TEMPLATE.format(
        project_name=payload["project_name"].tame(check_string),
    )


def get_body_for_http_request(payload: WildValue) -> str:
    return _render_build_notice(
        payload["build_url"].tame(check_string),
        payload["committer"].tame(check_string),
        payload["branch"].tame(check_string),
        payload["status"].tame(check_string),
    )

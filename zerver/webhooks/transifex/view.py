# Webhooks for external integrations.

from typing import Literal

from django.http import HttpRequest, HttpResponse
from pydantic import Json

from zerver.decorator import webhook_view
from zerver.lib.exceptions import UnsupportedWebhookEventTypeError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import typed_endpoint
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

All_EVENT_TYPES = ["translated", "review"]


_transifex_display = load_native_contract("ZULIP_RUST_TRANSIFEX_DISPLAY", "TRANSIFEX_DISPLAY_API")
_render_prepared_transifex = getattr(_transifex_display, "render_prepared_transifex", None)


def render_notice(
    project: str, language: str, resource: str, event: Literal["translated", "review"]
) -> tuple[str, str]:
    if callable(_render_prepared_transifex):
        rendered = _render_prepared_transifex(project, language, resource, event == "review")
        if isinstance(rendered, tuple):
            return rendered
    action = "reviewed" if event == "review" else "translated"
    return f"{project} in {language}", f"Resource {resource} fully {action}."


@webhook_view("Transifex", notify_bot_owner_on_invalid_json=False, all_event_types=All_EVENT_TYPES)
@typed_endpoint
def api_transifex_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    project: str,
    resource: str,
    language: str,
    event: str,
    translated: Json[int] | None = None,
    reviewed: Json[int] | None = None,
) -> HttpResponse:
    notification_type: Literal["translated", "review"]
    if event == "translation_completed":
        notification_type = "translated"
    elif event == "review_completed":
        notification_type = "review"
    else:
        raise UnsupportedWebhookEventTypeError(event)
    topic_name, body = render_notice(project, language, resource, notification_type)
    check_send_webhook_message(request, user_profile, topic_name, body, notification_type)
    return json_success(request)

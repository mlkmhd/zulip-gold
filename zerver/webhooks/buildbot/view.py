from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.exceptions import UnsupportedWebhookEventTypeError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_int, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

ALL_EVENT_TYPES = ["new", "finished"]


_buildbot_display = load_native_contract("ZULIP_RUST_BUILDBOT_DISPLAY", "BUILDBOT_DISPLAY_API")
_render_prepared_buildbot = getattr(_buildbot_display, "render_prepared_buildbot", None)


def _render_build(build_id: int, name: str, url: str, status: str | None) -> str:
    if _render_prepared_buildbot is not None:
        rendered = _render_prepared_buildbot((str(build_id), name, url, status))
        if isinstance(rendered, str):
            return rendered

    if status is None:
        return f"Build [#{build_id}]({url}) for **{name}** started."
    return f"Build [#{build_id}]({url}) (result: {status}) for **{name}** finished."


@webhook_view("Buildbot", all_event_types=ALL_EVENT_TYPES)
@typed_endpoint
def api_buildbot_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    topic_name = payload["project"].tame(check_string)
    if not topic_name:
        topic_name = "general"
    body = get_message(payload)
    check_send_webhook_message(
        request, user_profile, topic_name, body, payload["event"].tame(check_string)
    )
    return json_success(request)


def get_message(payload: WildValue) -> str:
    event = payload["event"].tame(check_string)
    status = None
    if event == "finished":
        # See http://docs.buildbot.net/latest/developer/results.html
        results = ("success", "warnings", "failure", "skipped", "exception", "retry", "cancelled")
        result = payload["results"].tame(check_int)
        status = results[result] if 0 <= result < len(results) else "unknown"
    elif event != "new":
        raise UnsupportedWebhookEventTypeError(event)

    return _render_build(
        payload["buildid"].tame(check_int),
        payload["buildername"].tame(check_string),
        payload["url"].tame(check_string),
        status,
    )

# Webhooks for external integrations.
import time

from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_float, check_int, check_string, check_union
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

MESSAGE_TEMPLATE = (
    "You are going to derail from goal **{goal_name}** in **{time:0.1f} hours**. "
    "You need **{limsum}** to avoid derailing.\n"
    "* Pledge: **${pledge}** {expression}\n"
)


_beeminder_display = load_native_contract("ZULIP_RUST_BEEMINDER_DISPLAY", "BEEMINDER_DISPLAY_API")
_render_prepared_beeminder = getattr(_beeminder_display, "render_prepared_beeminder", None)


def _render_notice(
    goal_name: str, time_remain: float, limsum: str, pledge: float, expression: str
) -> str:
    if callable(_render_prepared_beeminder):
        rendered = _render_prepared_beeminder(
            goal_name, f"{time_remain:0.1f}", limsum, f"{pledge}", expression
        )
        if isinstance(rendered, str):
            return rendered
    return MESSAGE_TEMPLATE.format(
        goal_name=goal_name, time=time_remain, limsum=limsum, pledge=pledge, expression=expression
    )


def get_time(payload: WildValue) -> float:
    losedate = payload["goal"]["losedate"].tame(check_int)
    time_remaining = (losedate - time.time()) / 3600
    return time_remaining


@webhook_view("Beeminder")
@typed_endpoint
def api_beeminder_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    goal_name = payload["goal"]["slug"].tame(check_string)
    limsum = payload["goal"]["limsum"].tame(check_string)
    pledge = payload["goal"]["pledge"].tame(check_union([check_int, check_float]))
    time_remain = get_time(payload)  # time in hours
    # To show user's probable reaction by looking at pledge amount
    if pledge > 0:
        expression = ":worried:"
    else:
        expression = ":relieved:"

    topic_name = "beekeeper"
    body = _render_notice(goal_name, time_remain, limsum, pledge, expression)
    check_send_webhook_message(request, user_profile, topic_name, body)
    return json_success(request)

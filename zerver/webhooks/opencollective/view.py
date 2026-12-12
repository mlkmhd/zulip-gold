from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

MEMBER_NAME_TEMPLATE = "{name}"
AMOUNT_TEMPLATE = "{amount}"

_opencollective_display = load_native_contract(
    "ZULIP_RUST_OPENCOLLECTIVE_DISPLAY", "OPENCOLLECTIVE_DISPLAY_API"
)
_render_prepared_opencollective = getattr(
    _opencollective_display, "render_prepared_opencollective", None
)


def render_donation(name: str, amount: str) -> str:
    if callable(_render_prepared_opencollective):
        body = _render_prepared_opencollective(name, amount)
        if isinstance(body, str):
            return body
    if name == "Incognito":
        return f"An **Incognito** member donated **{amount}**! :tada:"
    return f"@_**{name}** donated **{amount}**! :tada:"


@webhook_view("OpenCollective")
@typed_endpoint
def api_opencollective_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    name = get_name(payload)
    amount = get_amount(payload)

    body = render_donation(name, amount)

    topic_name = "New Member"

    # send the message
    check_send_webhook_message(request, user_profile, topic_name, body)

    return json_success(request)


def get_name(payload: WildValue) -> str:
    return MEMBER_NAME_TEMPLATE.format(
        name=payload["data"]["member"]["memberCollective"]["name"].tame(check_string)
    )


def get_amount(payload: WildValue) -> str:
    return AMOUNT_TEMPLATE.format(
        amount=payload["data"]["order"]["formattedAmount"].tame(check_string)
    )

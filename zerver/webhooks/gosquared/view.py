from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.exceptions import UnsupportedWebhookEventTypeError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_bool, check_int, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

TRAFFIC_SPIKE_TEMPLATE = "[{website_name}]({website_url}) has {user_num} visitors online."
CHAT_MESSAGE_TEMPLATE = """
The {status} **{name}** messaged:

``` quote
{content}
```
""".strip()


_gosquared_display = load_native_contract("ZULIP_RUST_GOSQUARED_DISPLAY", "GOSQUARED_DISPLAY_API")
_render_prepared_gosquared_traffic = getattr(
    _gosquared_display, "render_prepared_gosquared_traffic", None
)
_render_prepared_gosquared_chat = getattr(
    _gosquared_display, "render_prepared_gosquared_chat", None
)


def _render_traffic(domain: str, url: str, visitors: int) -> str:
    if callable(_render_prepared_gosquared_traffic):
        rendered = _render_prepared_gosquared_traffic(domain, url, visitors)
        if isinstance(rendered, str):
            return rendered
    return TRAFFIC_SPIKE_TEMPLATE.format(website_name=domain, website_url=url, user_num=visitors)


def _render_chat(status: str, name: str, content: str) -> str:
    if callable(_render_prepared_gosquared_chat):
        rendered = _render_prepared_gosquared_chat(status, name, content)
        if isinstance(rendered, str):
            return rendered
    return CHAT_MESSAGE_TEMPLATE.format(status=status, name=name, content=content)


ALL_EVENT_TYPES = ["chat_message", "traffic_spike"]


@webhook_view("GoSquared", all_event_types=ALL_EVENT_TYPES)
@typed_endpoint
def api_gosquared_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    body = ""
    topic_name = ""

    # Unfortunately, there is no other way to infer the event type
    # than just inferring it from the payload's attributes
    # Traffic spike/dip event
    if "concurrents" in payload and "siteDetails" in payload:
        domain_name = payload["siteDetails"]["domain"].tame(check_string)
        user_num = payload["concurrents"].tame(check_int)
        user_acc = payload["siteDetails"]["acct"].tame(check_string)
        acc_url = "https://www.gosquared.com/now/" + user_acc
        body = _render_traffic(domain_name, acc_url, user_num)
        topic_name = f"GoSquared - {domain_name}"
        check_send_webhook_message(request, user_profile, topic_name, body, "traffic_spike")

    # Live chat message event
    elif "message" in payload and "person" in payload:
        # Only support non-direct messages
        if not payload["message"]["private"].tame(check_bool):
            session_title = payload["message"]["session"]["title"].tame(check_string)
            topic_name = f"Live chat session - {session_title}"
            body = _render_chat(
                payload["person"]["status"].tame(check_string),
                payload["person"]["_anon"]["name"].tame(check_string),
                payload["message"]["content"].tame(check_string),
            )
            check_send_webhook_message(request, user_profile, topic_name, body, "chat_message")
    else:
        raise UnsupportedWebhookEventTypeError("unknown_event")

    return json_success(request)

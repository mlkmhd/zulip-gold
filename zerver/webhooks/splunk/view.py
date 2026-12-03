# Webhooks for external integrations.
from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile
from zerver.models.constants import MAX_TOPIC_NAME_LENGTH

MESSAGE_TEMPLATE = """
Splunk alert from saved search:
* **Search**: [{search}]({link})
* **Host**: {host}
* **Source**: `{source}`
* **Raw**: `{raw}`
""".strip()


_splunk_display = load_native_contract("ZULIP_RUST_SPLUNK_DISPLAY", "SPLUNK_DISPLAY_API")
_render_prepared_splunk = getattr(_splunk_display, "render_prepared_splunk", None)


def _render_notice(search: str, link: str, host: str, source: str, raw: str) -> str:
    if callable(_render_prepared_splunk):
        rendered = _render_prepared_splunk(search, link, host, source, raw)
        if isinstance(rendered, str):
            return rendered
    return MESSAGE_TEMPLATE.format(search=search, link=link, host=host, source=source, raw=raw)


@webhook_view("Splunk")
@typed_endpoint
def api_splunk_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    # use default values if expected data is not provided
    search_name = payload.get("search_name", "Missing search_name").tame(check_string)
    results_link = payload.get("results_link", "Missing results_link").tame(check_string)
    host = payload.get("result", {}).get("host", "Missing host").tame(check_string)
    source = payload.get("result", {}).get("source", "Missing source").tame(check_string)
    raw = payload.get("result", {}).get("_raw", "Missing _raw").tame(check_string)

    # for the default topic, use search name but truncate if too long
    if len(search_name) >= MAX_TOPIC_NAME_LENGTH:
        topic_name = f"{search_name[: (MAX_TOPIC_NAME_LENGTH - 3)]}..."
    else:
        topic_name = search_name

    # construct the message body
    body = _render_notice(search_name, results_link, host, source, raw)

    # send the message
    check_send_webhook_message(request, user_profile, topic_name, body)

    return json_success(request)

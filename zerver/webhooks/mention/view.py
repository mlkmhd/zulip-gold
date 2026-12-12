# Webhooks for external integrations.
from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

MENTION_TEMPLATE = """
**[{title}]({url})**:

``` quote
{description}
```
""".strip()


_mention_display = load_native_contract("ZULIP_RUST_MENTION_DISPLAY", "MENTION_DISPLAY_API")
_render_prepared_mention_notice = getattr(_mention_display, "render_prepared_mention_notice", None)


def render_notice(title: str, url: str, description: str) -> str:
    if callable(_render_prepared_mention_notice):
        rendered = _render_prepared_mention_notice(title, url, description)
        if isinstance(rendered, str):
            return rendered
    return MENTION_TEMPLATE.format(title=title, url=url, description=description)


@webhook_view("Mention")
@typed_endpoint
def api_mention_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    title = payload["title"].tame(check_string)
    source_url = payload["url"].tame(check_string)
    description = payload["description"].tame(check_string)
    body = render_notice(title, source_url, description)
    topic_name = "news"

    # send the message
    check_send_webhook_message(request, user_profile, topic_name, body)

    return json_success(request)

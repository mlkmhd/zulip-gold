from datetime import datetime

from django.http import HttpRequest, HttpResponse
from django.utils.translation import gettext as _
from pydantic import Json

from zerver.decorator import webhook_view
from zerver.lib.exceptions import JsonableError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.timestamp import datetime_to_global_time
from zerver.lib.typed_endpoint import typed_endpoint
from zerver.lib.validator import WildValue, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

MATCHES_TEMPLATE = '[Search for "{name}"]({url}) found **{number}** matches:\n'
SEARCH_TEMPLATE = """
{timestamp} - {source} - {query}:
``` quote
{message}
```
""".strip()


_papertrail_display = load_native_contract(
    "ZULIP_RUST_PAPERTRAIL_DISPLAY", "PAPERTRAIL_DISPLAY_API"
)
_render_prepared_papertrail = getattr(_papertrail_display, "render_prepared_papertrail", None)


def _render_matches(name: str, url: str, number: str) -> str:
    if callable(_render_prepared_papertrail):
        rendered = _render_prepared_papertrail("matches", name, url, number, "")
        if isinstance(rendered, str):
            return rendered
    return MATCHES_TEMPLATE.format(name=name, url=url, number=number)


def _render_event(timestamp: str, source: str, query: str, message: str) -> str:
    if callable(_render_prepared_papertrail):
        rendered = _render_prepared_papertrail("event", timestamp, source, query, message)
        if isinstance(rendered, str):
            return rendered
    return SEARCH_TEMPLATE.format(timestamp=timestamp, source=source, query=query, message=message)


@webhook_view("Papertrail")
@typed_endpoint
def api_papertrail_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: Json[WildValue],
) -> HttpResponse:
    if "events" not in payload:
        raise JsonableError(_("Events key is missing from payload"))

    matches = _render_matches(
        payload["saved_search"]["name"].tame(check_string),
        payload["saved_search"]["html_search_url"].tame(check_string),
        str(len(payload["events"])),
    )
    message = [matches]

    for i, event in enumerate(payload["events"]):
        event_text = _render_event(
            datetime_to_global_time(
                datetime.fromisoformat(event["received_at"].tame(check_string))
            ),
            event["source_name"].tame(check_string),
            payload["saved_search"]["query"].tame(check_string),
            event["message"].tame(check_string),
        )

        message.append(event_text)

        if i >= 3:
            message.append(
                "[See more]({})".format(
                    payload["saved_search"]["html_search_url"].tame(check_string)
                )
            )
            break

    post = "\n".join(message)
    topic_name = "logs"

    check_send_webhook_message(request, user_profile, topic_name, post)
    return json_success(request)

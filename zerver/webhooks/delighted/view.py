from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_int, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

PROMOTER = """
Kudos! You have a new promoter. Score of {score}/10 from {email}:

``` quote
{comment}
```
""".strip()

FEEDBACK = """
Great! You have new feedback. Score of {score}/10 from {email}:

``` quote
{comment}
```
""".strip()


_delighted_display = load_native_contract("ZULIP_RUST_DELIGHTED_DISPLAY", "DELIGHTED_DISPLAY_API")
_render_prepared_delighted = getattr(_delighted_display, "render_prepared_delighted", None)


def body_template(score: int) -> str:
    if score >= 7:
        return PROMOTER
    else:
        return FEEDBACK


def render_survey_response(email: str, score: int, comment: str) -> str:
    if _render_prepared_delighted is not None:
        rendered = _render_prepared_delighted(email, str(score), comment, score >= 7)
        if isinstance(rendered, str):
            return rendered
    return body_template(score).format(email=email, score=score, comment=comment)


@webhook_view("Delighted")
@typed_endpoint
def api_delighted_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    person = payload["event_data"]["person"]
    email = person["email"].tame(check_string)
    score = payload["event_data"]["score"].tame(check_int)
    comment = payload["event_data"]["comment"].tame(check_string)

    body = render_survey_response(email, score, comment)
    topic_name = "Survey response"

    check_send_webhook_message(request, user_profile, topic_name, body)
    return json_success(request)

from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_int, check_none_or, check_string, check_url
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

MESSAGE_TEMPLATE = """
{action} {first_name} {last_name} (ID: {candidate_id}), applying for:
* **Role**: {role}
* **Emails**: {emails}
* **Attachments**: {attachments}
""".strip()


_greenhouse_display = load_native_contract(
    "ZULIP_RUST_GREENHOUSE_DISPLAY", "GREENHOUSE_DISPLAY_API"
)
_render_prepared_greenhouse = getattr(_greenhouse_display, "render_prepared_greenhouse", None)


def render_message_body(
    action: str,
    first_name: str,
    last_name: str,
    candidate_id: str,
    role: str,
    emails: str,
    attachments: str,
) -> str:
    if callable(_render_prepared_greenhouse):
        rendered = _render_prepared_greenhouse(
            action, first_name, last_name, candidate_id, role, emails, attachments
        )
        if isinstance(rendered, str):
            return rendered
    return MESSAGE_TEMPLATE.format(
        action=action,
        first_name=first_name,
        last_name=last_name,
        candidate_id=candidate_id,
        role=role,
        emails=emails,
        attachments=attachments,
    )


def dict_list_to_string(some_list: WildValue) -> str:
    response_chunks = []
    for item in some_list:
        item_type = item.get("type", "").tame(check_string).title()
        item_value = item.get("value").tame(check_none_or(check_string))
        item_url = item.get("url").tame(check_none_or(check_url))
        if item_type and item_value:
            response_chunks.append(f"{item_value} ({item_type})")
        elif item_type and item_url:
            response_chunks.append(f"[{item_type}]({item_url})")

    return ", ".join(response_chunks)


@webhook_view("Greenhouse")
@typed_endpoint
def api_greenhouse_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    action = payload["action"].tame(check_string)
    if action == "ping":
        return json_success(request)

    if action == "update_candidate":
        candidate = payload["payload"]["candidate"]
    else:
        candidate = payload["payload"]["application"]["candidate"]
    action = action.replace("_", " ").title()
    application = payload["payload"]["application"]

    body = render_message_body(
        action=action,
        first_name=candidate["first_name"].tame(check_string),
        last_name=candidate["last_name"].tame(check_string),
        candidate_id=str(candidate["id"].tame(check_int)),
        role=application["jobs"][0]["name"].tame(check_string),
        emails=dict_list_to_string(application["candidate"]["email_addresses"]),
        attachments=dict_list_to_string(application["candidate"]["attachments"]),
    )

    topic_name = "{} - {}".format(action, str(candidate["id"].tame(check_int)))

    check_send_webhook_message(request, user_profile, topic_name, body)
    return json_success(request)

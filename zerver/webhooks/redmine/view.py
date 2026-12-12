from django.http import HttpRequest, HttpResponse

from zerver.decorator import webhook_view
from zerver.lib.exceptions import UnsupportedWebhookEventTypeError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_int, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile

ISSUE_OPENED_MESSAGE_TEMPLATE = (
    "**{author_name}** opened {issue_link}{assignee_info}.{issue_description}"
)

ISSUE_UPDATED_MESSAGE_TEMPLATE = "**{author_name}** updated {issue_link}.{journal_notes}"

CONTENT_MESSAGE_TEMPLATE = "\n\n~~~ quote\n{message}\n~~~"


try:
    _rust_redmine_display = load_native_contract(
        "ZULIP_RUST_REDMINE_DISPLAY", "REDMINE_DISPLAY_API"
    )
except ImportError:
    _rust_redmine_display = None

_rust_format_redmine_display_issue_label = getattr(
    _rust_redmine_display, "format_redmine_display_issue_label", None
)
_rust_join_redmine_display_name = getattr(_rust_redmine_display, "join_redmine_display_name", None)
_render_prepared_redmine_notice = getattr(
    _rust_redmine_display, "render_prepared_redmine_notice", None
)


def render_notice(event: str, author: str, link: str, assignee: str, content: str) -> str:
    if callable(_render_prepared_redmine_notice):
        rendered = _render_prepared_redmine_notice(event, author, link, assignee, content)
        if isinstance(rendered, str):
            return rendered
    quoted = CONTENT_MESSAGE_TEMPLATE.format(message=content) if content else ""
    if event == "opened":
        return ISSUE_OPENED_MESSAGE_TEMPLATE.format(
            author_name=author, issue_link=link, assignee_info=assignee, issue_description=quoted
        )
    return ISSUE_UPDATED_MESSAGE_TEMPLATE.format(
        author_name=author, issue_link=link, journal_notes=quoted
    )


def _extract_issue_label(issue: WildValue) -> str:
    id = issue["id"].tame(check_int)
    subject = issue["subject"].tame(check_string)
    if (
        type(id) is int
        and type(subject) is str
        and callable(_rust_format_redmine_display_issue_label)
    ):
        rendered = _rust_format_redmine_display_issue_label(id, subject)
        if type(rendered) is str:
            return rendered
    return f"#{id} {subject}"


def get_issue_topic(payload: WildValue) -> str:
    issue_label = _extract_issue_label(payload["issue"])
    return f"Issue {issue_label}"


def _get_issue_link(payload: WildValue) -> str:
    url = payload["url"].tame(check_string)
    issue = payload["issue"]
    issue_label = _extract_issue_label(issue)
    return f"[{issue_label}]({url})"


def _get_user_name(user: WildValue) -> str:
    first_name = user["firstname"].tame(check_string)
    if type(first_name) is str and callable(_rust_join_redmine_display_name):
        last_name = user["lastname"].tame(check_string)
        if type(last_name) is str:
            rendered = _rust_join_redmine_display_name(first_name, last_name)
            if type(rendered) is str:
                return rendered
        return f"{first_name} {last_name}"
    return f"{first_name} {user['lastname'].tame(check_string)}"


def _get_assignee_string(issue: WildValue) -> str:
    if assignee := issue.get("assignee"):
        assignee_name = _get_user_name(assignee)
        return f" for **{assignee_name}**"
    return ""


def handle_issue_opened(payload: WildValue) -> str:
    issue = payload["issue"]
    author_name = _get_user_name(issue["author"])
    issue_link = _get_issue_link(payload)
    assignee_info = _get_assignee_string(issue)

    issue_description = ""
    if issue.get("description") and (
        description := issue["description"].tame(check_string).strip()
    ):
        issue_description = description

    return render_notice("opened", author_name, issue_link, assignee_info, issue_description)


def handle_issue_updated(payload: WildValue) -> str:
    author_name = _get_user_name(payload["journal"]["author"])
    issue_link = _get_issue_link(payload)

    journal_notes = ""
    if (
        (journal := payload.get("journal"))
        and (notes := journal.get("notes"))
        and (tamed_notes := notes.tame(check_string).strip())
    ):
        journal_notes = tamed_notes

    return render_notice("updated", author_name, issue_link, "", journal_notes)


REDMINE_EVENT_FUNCTION_MAPPER = {
    "opened": handle_issue_opened,
    "updated": handle_issue_updated,
}

ALL_EVENT_TYPES = list(REDMINE_EVENT_FUNCTION_MAPPER.keys())


@webhook_view("Redmine", notify_bot_owner_on_invalid_json=True, all_event_types=ALL_EVENT_TYPES)
@typed_endpoint
def api_redmine_webhook(
    request: HttpRequest, user_profile: UserProfile, *, payload: JsonBodyPayload[WildValue]
) -> HttpResponse:
    redmine_payload = payload["payload"]
    event = redmine_payload["action"].tame(check_string)

    if event not in REDMINE_EVENT_FUNCTION_MAPPER:
        raise UnsupportedWebhookEventTypeError(event)

    topic_name = get_issue_topic(redmine_payload)
    content_func = REDMINE_EVENT_FUNCTION_MAPPER[event]
    content = content_func(redmine_payload)
    check_send_webhook_message(request, user_profile, topic_name, content, event)

    return json_success(request)

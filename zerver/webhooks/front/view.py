from collections.abc import Callable

from django.http import HttpRequest, HttpResponse
from django.utils.translation import gettext as _

from zerver.decorator import webhook_view
from zerver.lib.exceptions import JsonableError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import JsonBodyPayload, typed_endpoint
from zerver.lib.validator import WildValue, check_string
from zerver.lib.webhooks.common import check_send_webhook_message
from zerver.models import UserProfile


def get_message_data(payload: WildValue) -> tuple[str, str, str, str]:
    link = "https://app.frontapp.com/open/" + payload["target"]["data"]["id"].tame(check_string)
    outbox = payload["conversation"]["recipient"]["handle"].tame(check_string)
    inbox = payload["source"]["data"][0]["address"].tame(check_string)
    subject = payload["conversation"]["subject"].tame(check_string)
    return link, outbox, inbox, subject


def get_source_name(payload: WildValue) -> str:
    type = payload["source"]["_meta"]["type"].tame(check_string)
    if type == "teammate":
        first_name = payload["source"]["data"]["first_name"].tame(check_string)
        last_name = payload["source"]["data"]["last_name"].tame(check_string)
        return f"{first_name} {last_name}"
    elif type == "rule":
        name = payload["source"]["data"]["name"].tame(check_string)
        return f"'{name}' rule"
    return f"({type})"


def get_target_name(payload: WildValue) -> str:
    first_name = payload["target"]["data"]["first_name"].tame(check_string)
    last_name = payload["target"]["data"]["last_name"].tame(check_string)
    return f"{first_name} {last_name}"


_front_message_display = load_native_contract(
    "ZULIP_RUST_FRONT_MESSAGE_DISPLAY", "FRONT_MESSAGE_DISPLAY_API"
)
_render_prepared_front_message = getattr(
    _front_message_display, "render_prepared_front_message", None
)


def _render_message_notice(
    label: str, link: str, sender: str, recipient: str, subject: str | None
) -> str:
    if _render_prepared_front_message is not None:
        rendered = _render_prepared_front_message(label, link, sender, recipient, subject)
        if isinstance(rendered, str):
            return rendered
    line = f"[{label}]({link}) from **{sender}** to **{recipient}**"
    if subject is None:
        return line + "."
    return f"{line}:\n```quote\n*Subject*: {subject}\n```"


def get_inbound_message_body(payload: WildValue) -> str:
    link, outbox, inbox, subject = get_message_data(payload)
    return _render_message_notice("Inbound message", link, outbox, inbox, subject)


def get_outbound_message_body(payload: WildValue) -> str:
    link, outbox, inbox, subject = get_message_data(payload)
    return _render_message_notice("Outbound message", link, inbox, outbox, subject)


def get_outbound_reply_body(payload: WildValue) -> str:
    link, outbox, inbox, _subject = get_message_data(payload)
    return _render_message_notice("Outbound reply", link, inbox, outbox, None)


_front_interaction_display = load_native_contract(
    "ZULIP_RUST_FRONT_INTERACTION_DISPLAY", "FRONT_INTERACTION_DISPLAY_API"
)
_render_prepared_front_interaction = getattr(
    _front_interaction_display, "render_prepared_front_interaction", None
)


def _render_interaction(variant: str, actor: str, value: str) -> str:
    if _render_prepared_front_interaction is not None:
        rendered = _render_prepared_front_interaction(variant, actor, value)
        if isinstance(rendered, str):
            return rendered
    if variant == "comment":
        return f"**{actor}** left a comment:\n```quote\n{value}\n```"
    if variant == "assign":
        if actor == value:
            return f"**{actor}** assigned themselves."
        return f"**{actor}** assigned **{value}**."
    if variant == "tag":
        return f"**{actor}** added tag **{value}**."
    assert variant == "untag"
    return f"**{actor}** removed tag **{value}**."


def get_comment_body(payload: WildValue) -> str:
    name = get_source_name(payload)
    comment = payload["target"]["data"]["body"].tame(check_string)
    return _render_interaction("comment", name, comment)


def get_conversation_assigned_body(payload: WildValue) -> str:
    source_name = get_source_name(payload)
    target_name = get_target_name(payload)
    return _render_interaction("assign", source_name, target_name)


_front_lifecycle_display = load_native_contract(
    "ZULIP_RUST_FRONT_LIFECYCLE_DISPLAY", "FRONT_LIFECYCLE_DISPLAY_API"
)
_render_prepared_front_lifecycle = getattr(
    _front_lifecycle_display, "render_prepared_front_lifecycle", None
)


def _render_sender_action(action: str, name: str) -> str:
    if _render_prepared_front_lifecycle is not None:
        rendered = _render_prepared_front_lifecycle(action, name)
        if isinstance(rendered, str):
            return rendered
    return f"{action} by **{name}**."


def get_conversation_unassigned_body(payload: WildValue) -> str:
    return _render_sender_action("Unassigned", get_source_name(payload))


def get_conversation_archived_body(payload: WildValue) -> str:
    return _render_sender_action("Archived", get_source_name(payload))


def get_conversation_reopened_body(payload: WildValue) -> str:
    return _render_sender_action("Reopened", get_source_name(payload))


def get_conversation_deleted_body(payload: WildValue) -> str:
    return _render_sender_action("Deleted", get_source_name(payload))


def get_conversation_restored_body(payload: WildValue) -> str:
    return _render_sender_action("Restored", get_source_name(payload))


def get_conversation_tagged_body(payload: WildValue) -> str:
    name = get_source_name(payload)
    tag = payload["target"]["data"]["name"].tame(check_string)
    return _render_interaction("tag", name, tag)


def get_conversation_untagged_body(payload: WildValue) -> str:
    name = get_source_name(payload)
    tag = payload["target"]["data"]["name"].tame(check_string)
    return _render_interaction("untag", name, tag)


EVENT_FUNCTION_MAPPER = {
    "inbound": get_inbound_message_body,
    "outbound": get_outbound_message_body,
    "out_reply": get_outbound_reply_body,
    "comment": get_comment_body,
    "mention": get_comment_body,
    "assign": get_conversation_assigned_body,
    "unassign": get_conversation_unassigned_body,
    "archive": get_conversation_archived_body,
    "reopen": get_conversation_reopened_body,
    "trash": get_conversation_deleted_body,
    "restore": get_conversation_restored_body,
    "tag": get_conversation_tagged_body,
    "untag": get_conversation_untagged_body,
}

ALL_EVENT_TYPES = list(EVENT_FUNCTION_MAPPER.keys())


def get_body_based_on_event(event: str) -> Callable[[WildValue], str]:
    return EVENT_FUNCTION_MAPPER[event]


@webhook_view("Front", all_event_types=ALL_EVENT_TYPES)
@typed_endpoint
def api_front_webhook(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    payload: JsonBodyPayload[WildValue],
) -> HttpResponse:
    event = payload["type"].tame(check_string)
    if event not in EVENT_FUNCTION_MAPPER:
        raise JsonableError(_("Unknown webhook request"))

    topic_name = payload["conversation"]["id"].tame(check_string)
    body = get_body_based_on_event(event)(payload)
    check_send_webhook_message(request, user_profile, topic_name, body, event)

    return json_success(request)

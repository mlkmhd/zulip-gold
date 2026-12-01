from typing import Annotated, Literal, cast

from django.http import HttpRequest, HttpResponse
from django.utils.translation import gettext as _
from pydantic import NonNegativeInt

from zerver.actions.scheduled_messages import (
    check_schedule_message,
    delete_scheduled_message,
    edit_scheduled_message,
)
from zerver.lib.exceptions import JsonableError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.request import RequestNotes
from zerver.lib.response import json_success
from zerver.lib.scheduled_messages import (
    ScheduledJobBoolean,
    ScheduledJobInteger,
    ScheduledJobRecipients,
    get_undelivered_reminders,
    get_undelivered_scheduled_messages,
    parse_scheduled_message_recipient,
    scheduled_create_result,
    validate_scheduled_delivery_time,
)
from zerver.lib.typed_endpoint import (
    ApiParamConfig,
    OptionalTopic,
    PathOnly,
    typed_endpoint,
    typed_endpoint_without_parameters,
)
from zerver.lib.typed_endpoint_validators import check_string_in_validator
from zerver.models import Message, UserProfile
from zerver.models.scheduled_jobs import (
    APIReminderDirectMessageDict,
    APIScheduledDirectMessageDict,
    APIScheduledStreamMessageDict,
)

_rust_prepared_scheduled_response = load_native_contract(
    "ZULIP_RUST_PREPARED_SCHEDULED_RESPONSE", "PREPARED_SCHEDULED_RESPONSE_API"
)
_build_prepared_scheduled_list_envelope = getattr(
    _rust_prepared_scheduled_response, "build_prepared_scheduled_list_envelope", None
)


def _scheduled_list_envelope(
    field: Literal["scheduled_messages", "reminders"],
    rows: list[APIScheduledDirectMessageDict | APIScheduledStreamMessageDict]
    | list[APIReminderDirectMessageDict],
) -> dict[
    str,
    list[APIScheduledDirectMessageDict | APIScheduledStreamMessageDict]
    | list[APIReminderDirectMessageDict],
]:
    if _build_prepared_scheduled_list_envelope is not None:
        return _build_prepared_scheduled_list_envelope(field, rows)
    return {field: rows}


@typed_endpoint_without_parameters
def fetch_scheduled_messages(request: HttpRequest, user_profile: UserProfile) -> HttpResponse:
    return json_success(
        request,
        data=_scheduled_list_envelope(
            "scheduled_messages", get_undelivered_scheduled_messages(user_profile)
        ),
    )


@typed_endpoint_without_parameters
def fetch_reminders(request: HttpRequest, user_profile: UserProfile) -> HttpResponse:
    return json_success(
        request, data=_scheduled_list_envelope("reminders", get_undelivered_reminders(user_profile))
    )


@typed_endpoint
def delete_scheduled_messages(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    scheduled_message_id: PathOnly[NonNegativeInt],
) -> HttpResponse:
    delete_scheduled_message(user_profile, scheduled_message_id)
    return json_success(request)


_scheduled_patch_header_backend = load_native_contract(
    "ZULIP_RUST_SCHEDULED_PATCH_HEADER", "SCHEDULED_PATCH_HEADER_API"
)
_classify_prepared_scheduled_patch = getattr(
    _scheduled_patch_header_backend, "classify_prepared_scheduled_patch", None
)


def _classify_scheduled_patch_header(
    req_type: str | None,
    *,
    has_recipient: bool,
    has_topic: bool,
    has_content: bool,
    has_delivery_time: bool,
) -> str | None:
    native = _classify_prepared_scheduled_patch
    if native is not None:
        result = cast(
            "tuple[str | None, str | None] | None",
            native(req_type, has_recipient, has_topic, has_content, has_delivery_time),
        )
        if result is not None:
            recipient_type, error = result
            if error == "nothing_to_change":
                raise JsonableError(_("Nothing to change"))
            if error == "recipient_required":
                raise JsonableError(
                    _("Recipient required when updating type of scheduled message.")
                )
            if error == "topic_required":
                raise JsonableError(
                    _("Topic required when updating scheduled message type to channel.")
                )
            return recipient_type

    if req_type is None and not (has_recipient or has_topic or has_content or has_delivery_time):
        raise JsonableError(_("Nothing to change"))

    if not req_type:
        return None
    if not has_recipient:
        raise JsonableError(_("Recipient required when updating type of scheduled message."))

    # Stored scheduled jobs still use the legacy aliases.
    recipient_type = "stream" if req_type == "channel" else req_type
    if recipient_type == "stream" and not has_topic:
        raise JsonableError(_("Topic required when updating scheduled message type to channel."))
    return "private" if recipient_type == "direct" else recipient_type


@typed_endpoint
def update_scheduled_message_backend(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    message_content: Annotated[str | None, ApiParamConfig("content")] = None,
    req_type: Annotated[
        Annotated[str, check_string_in_validator(Message.API_RECIPIENT_TYPES)] | None,
        ApiParamConfig("type"),
    ] = None,
    scheduled_delivery_timestamp: ScheduledJobInteger | None = None,
    scheduled_message_id: PathOnly[NonNegativeInt],
    to: ScheduledJobRecipients | None = None,
    topic_name: OptionalTopic = None,
) -> HttpResponse:
    recipient_type_name = _classify_scheduled_patch_header(
        req_type,
        has_recipient=to is not None,
        has_topic=topic_name is not None,
        has_content=message_content is not None,
        has_delivery_time=scheduled_delivery_timestamp is not None,
    )

    message_to = None
    if to is not None:
        # Because the recipient_type_name may not be updated/changed,
        # we extract these updated recipient IDs in edit_scheduled_message.
        message_to = to

    deliver_at = None
    if scheduled_delivery_timestamp is not None:
        deliver_at = validate_scheduled_delivery_time(scheduled_delivery_timestamp)

    sender = user_profile
    client = RequestNotes.get_notes(request).client
    assert client is not None

    edit_scheduled_message(
        sender,
        client,
        scheduled_message_id,
        recipient_type_name,
        message_to,
        topic_name,
        message_content,
        deliver_at,
        realm=user_profile.realm,
    )

    return json_success(request)


@typed_endpoint
def create_scheduled_message_backend(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    message_content: Annotated[str, ApiParamConfig("content")],
    read_by_sender: ScheduledJobBoolean | None = None,
    req_to: Annotated[ScheduledJobRecipients, ApiParamConfig("to")],
    req_type: Annotated[
        Annotated[str, check_string_in_validator(Message.API_RECIPIENT_TYPES)],
        ApiParamConfig("type"),
    ],
    scheduled_delivery_timestamp: ScheduledJobInteger,
    topic_name: OptionalTopic = None,
) -> HttpResponse:
    deliver_at = validate_scheduled_delivery_time(scheduled_delivery_timestamp)

    sender = user_profile
    client = RequestNotes.get_notes(request).client
    assert client is not None

    recipient_type_name, message_to = parse_scheduled_message_recipient(req_type, req_to)

    scheduled_message_id = check_schedule_message(
        sender,
        client,
        recipient_type_name,
        message_to,
        topic_name,
        message_content,
        deliver_at,
        realm=user_profile.realm,
        read_by_sender=read_by_sender,
    )
    return json_success(request, data=scheduled_create_result(scheduled_message_id, reminder=False))

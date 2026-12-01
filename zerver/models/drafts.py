import os
from importlib import import_module
from typing import Any, cast

from django.db import models
from typing_extensions import override

from zerver.lib.display_recipient import get_display_recipient, get_recipient_ids
from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models.constants import MAX_TOPIC_NAME_LENGTH
from zerver.models.recipients import Recipient
from zerver.models.users import UserProfile

_rust_draft_serialization = (
    import_module("_zulip_backend")
    if os.environ.get("ZULIP_RUST_DRAFT_SERIALIZATION") == "1"
    else None
)


_rust_draft_get_display = load_native_contract(
    "ZULIP_RUST_DRAFT_GET_DISPLAY", "DRAFT_GET_DISPLAY_API"
)
_render_prepared_draft = getattr(_rust_draft_get_display, "render_prepared_draft", None)
_serialize_prepared_draft_list_rows = getattr(
    _rust_draft_get_display, "serialize_prepared_draft_list_rows", None
)


_draft_model_projection_backend = load_native_contract(
    "ZULIP_RUST_DRAFT_MODEL_PROJECTION", "DRAFT_MODEL_PROJECTION_API"
)
_render_projected_draft_list_rows = getattr(
    _draft_model_projection_backend, "render_projected_draft_list_rows", None
)


class Draft(models.Model):
    """Server-side storage model for storing drafts so that drafts can be synced across
    multiple clients/devices.
    """

    user_profile = models.ForeignKey(UserProfile, on_delete=models.CASCADE)
    recipient = models.ForeignKey(Recipient, null=True, on_delete=models.SET_NULL)
    topic = models.CharField(max_length=MAX_TOPIC_NAME_LENGTH, db_index=True)
    content = models.TextField()  # Length should not exceed MAX_MESSAGE_LENGTH
    last_edit_time = models.DateTimeField(db_index=True)

    @override
    def __str__(self) -> str:
        return f"{self.user_profile.email} / {self.id} / {self.last_edit_time}"

    def to_dict(
        self, *, rust_display_for_get: bool = False, rust_display_for_event: bool = False
    ) -> dict[str, Any]:
        if _rust_draft_serialization is not None:
            channel_id = None
            dm_members = None
            if self.recipient is not None:
                if self.recipient.type == Recipient.STREAM:
                    channel_id = self.recipient.type_id
                else:
                    dm_members = [member["id"] for member in get_display_recipient(self.recipient)]
            return cast(
                dict[str, object],
                _rust_draft_serialization.serialize_draft(
                    self.id,
                    self.user_profile_id,
                    channel_id,
                    dm_members,
                    self.topic,
                    self.content,
                    int(self.last_edit_time.timestamp()),
                ),
            )

        to, recipient_type_str = get_recipient_ids(self.recipient, self.user_profile_id)
        draft_id = self.id
        topic = self.topic
        content = self.content
        timestamp = int(self.last_edit_time.timestamp())
        if (rust_display_for_get or rust_display_for_event) and callable(_render_prepared_draft):
            row = _render_prepared_draft(
                (draft_id, recipient_type_str, to, topic, content, timestamp)
            )
            if type(row) is dict:
                return row
        return {
            "id": draft_id,
            "type": recipient_type_str,
            "to": to,
            "topic": topic,
            "content": content,
            "timestamp": timestamp,
        }


_reference_draft_to_dict = Draft.to_dict
_reference_draft_renderer = _render_prepared_draft


def draft_query_for_display(
    user_profile: UserProfile, *, newest_first: bool = False
) -> models.QuerySet[Draft]:
    query = Draft.objects.filter(user_profile=user_profile).order_by(
        "-last_edit_time" if newest_first else "last_edit_time"
    )
    if _render_projected_draft_list_rows is not None:
        return query.select_related("recipient")
    return query


def serialize_draft_list_rows(drafts: models.QuerySet[Draft]) -> list[dict[str, Any]]:
    native = _render_projected_draft_list_rows
    if (
        native is not None
        and _rust_draft_serialization is None
        and Draft.to_dict is _reference_draft_to_dict
        and _render_prepared_draft is _reference_draft_renderer
        and is_exact_runtime_type(drafts, models.QuerySet)
    ):
        result = cast("list[dict[str, Any]] | None", native(drafts, Draft, get_recipient_ids, int))
        if result is not None:
            return result
    if callable(_serialize_prepared_draft_list_rows):
        return cast("list[dict[str, Any]]", _serialize_prepared_draft_list_rows(drafts))
    return [draft.to_dict(rust_display_for_get=True) for draft in drafts]

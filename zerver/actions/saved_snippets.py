from typing import Any, TypeVar, cast

from django.db import transaction
from django.db.models import QuerySet
from django.utils.timezone import now as timezone_now
from django.utils.translation import gettext as _

from zerver.lib.event_types import (
    SavedSnippetFields,
    SavedSnippetsAddEvent,
    SavedSnippetsRemoveEvent,
    SavedSnippetsUpdateEvent,
)
from zerver.lib.exceptions import ResourceNotFoundError
from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import RealmAuditLog, SavedSnippet, UserProfile
from zerver.models.realm_audit_logs import AuditLogEventType
from zerver.tornado.django_api import send_event_on_commit

_native_saved_snippet_audit = load_native_contract(
    "ZULIP_RUST_PREPARED_SAVED_SNIPPET_AUDIT", "PREPARED_SAVED_SNIPPET_AUDIT_API"
)
_build_prepared_saved_snippet_audit = getattr(
    _native_saved_snippet_audit, "build_prepared_saved_snippet_audit", None
)


def _saved_snippet_creation_audit(snippet_id: int) -> dict[str, int]:
    native = _build_prepared_saved_snippet_audit
    if native is not None:
        return cast(dict[str, int], native(snippet_id))
    return {"saved_snippet_id": snippet_id}


@transaction.atomic(durable=True)
def do_create_saved_snippet(
    title: str,
    content: str,
    user_profile: UserProfile,
) -> SavedSnippet:
    saved_snippet = SavedSnippet.objects.create(
        realm=user_profile.realm,
        user_profile=user_profile,
        title=title,
        content=content,
    )

    RealmAuditLog.objects.create(
        realm=user_profile.realm,
        acting_user=user_profile,
        modified_user=user_profile,
        event_type=AuditLogEventType.SAVED_SNIPPET_CREATED,
        event_time=timezone_now(),
        extra_data=_saved_snippet_creation_audit(saved_snippet.id),
    )

    event = _saved_snippet_change_event(saved_snippet, SavedSnippetsAddEvent)
    send_event_on_commit(user_profile.realm, event, [user_profile.id])

    return saved_snippet


def do_edit_saved_snippet(
    saved_snippet_id: int,
    title: str | None,
    content: str | None,
    user_profile: UserProfile,
) -> SavedSnippet:
    try:
        saved_snippet = SavedSnippet.objects.get(id=saved_snippet_id, user_profile=user_profile)
    except SavedSnippet.DoesNotExist:
        raise ResourceNotFoundError(_("Saved snippet does not exist."))

    update_fields = []
    if title is not None:
        saved_snippet.title = title
        update_fields.append("title")
    if content is not None:
        saved_snippet.content = content
        update_fields.append("content")

    with transaction.atomic(durable=True):
        saved_snippet.save(update_fields=update_fields)

        event = _saved_snippet_change_event(saved_snippet, SavedSnippetsUpdateEvent)
        send_event_on_commit(user_profile.realm, event, [user_profile.id])

    return saved_snippet


try:
    _rust_saved_snippet_display = load_native_contract(
        "ZULIP_RUST_SAVED_SNIPPET_DISPLAY", "SAVED_SNIPPET_DISPLAY_API"
    )
except ImportError:
    _rust_saved_snippet_display = None

try:
    _saved_snippet_projected_rows_backend = load_native_contract(
        "ZULIP_RUST_SAVED_SNIPPET_DISPLAY", "SAVED_SNIPPET_PROJECTED_ROWS_API"
    )
except ImportError:
    _saved_snippet_projected_rows_backend = None

_render_projected_saved_snippet_rows = getattr(
    _saved_snippet_projected_rows_backend, "render_projected_saved_snippet_rows", None
)
_reference_saved_snippet_dict = SavedSnippet.to_api_dict

_render_saved_snippet_display_rows = getattr(
    _rust_saved_snippet_display, "render_saved_snippet_display_rows", None
)
_render_prepared_saved_snippet_get_rows = getattr(
    _rust_saved_snippet_display, "render_prepared_saved_snippet_get_rows", None
)


_render_prepared_saved_snippet_event_row = getattr(
    _rust_saved_snippet_display, "render_prepared_saved_snippet_event_row", None
)


def _saved_snippet_event_fields(snippet: SavedSnippet) -> SavedSnippetFields:
    if callable(_render_prepared_saved_snippet_event_row) and type(snippet) is SavedSnippet:
        row = (snippet.id, snippet.title, snippet.content, int(snippet.date_created.timestamp()))
        rendered = _render_prepared_saved_snippet_event_row(row)
        if rendered is not None:
            return SavedSnippetFields(**rendered)
        # Reuse the values already read when a string has custom behavior.
        return SavedSnippetFields(id=row[0], title=row[1], content=row[2], date_created=row[3])
    return SavedSnippetFields(**snippet.to_api_dict())


_native_saved_snippet_event = load_native_contract(
    "ZULIP_RUST_PREPARED_SAVED_SNIPPET_EVENT", "PREPARED_SAVED_SNIPPET_EVENT_API"
)
_build_prepared_saved_snippet_event = getattr(
    _native_saved_snippet_event, "build_prepared_saved_snippet_event", None
)
SavedSnippetChangeEventT = TypeVar(
    "SavedSnippetChangeEventT", SavedSnippetsAddEvent, SavedSnippetsUpdateEvent
)


def _saved_snippet_change_event(
    snippet: SavedSnippet, event: type[SavedSnippetChangeEventT]
) -> SavedSnippetChangeEventT:
    fields = _saved_snippet_event_fields(snippet)
    native = _build_prepared_saved_snippet_event
    if native is not None:
        return cast(SavedSnippetChangeEventT, native(fields, False, event))
    return event(saved_snippet=fields)


def _saved_snippet_removal_event(snippet_id: int) -> SavedSnippetsRemoveEvent:
    native = _build_prepared_saved_snippet_event
    if native is not None:
        return cast(SavedSnippetsRemoveEvent, native(snippet_id, True, SavedSnippetsRemoveEvent))
    return SavedSnippetsRemoveEvent(saved_snippet_id=snippet_id)


def do_get_saved_snippets(user_profile: UserProfile) -> list[dict[str, Any]]:
    saved_snippets = SavedSnippet.objects.filter(user_profile=user_profile)
    render_projected = _render_projected_saved_snippet_rows
    if (
        render_projected is not None
        and is_exact_runtime_type(saved_snippets, QuerySet)
        and SavedSnippet.to_api_dict is _reference_saved_snippet_dict
    ):
        fields = saved_snippets.values_list("id", "title", "content", "date_created")
        rows = cast("list[dict[str, Any]] | None", render_projected(fields, int))
        if rows is not None:
            return rows
        return [
            {"id": id, "title": title, "content": content, "date_created": int(date.timestamp())}
            for id, title, content, date in fields
        ]

    prepare = _render_prepared_saved_snippet_get_rows
    render = _render_saved_snippet_display_rows
    if prepare is not None and callable(render):
        return cast(list[dict[str, Any]], prepare(saved_snippets, SavedSnippet, render, int))
    return [saved_snippet.to_api_dict() for saved_snippet in saved_snippets]


def do_delete_saved_snippet(
    saved_snippet_id: int,
    user_profile: UserProfile,
) -> None:
    try:
        saved_snippet = SavedSnippet.objects.get(id=saved_snippet_id, user_profile=user_profile)
    except SavedSnippet.DoesNotExist:
        raise ResourceNotFoundError(_("Saved snippet does not exist."))
    saved_snippet.delete()

    event = _saved_snippet_removal_event(saved_snippet_id)
    send_event_on_commit(user_profile.realm, event, [user_profile.id])

from typing import Any

from django.db.models import QuerySet
from django.http import HttpRequest, HttpResponse

from zerver.lib.drafts import (
    DraftBatchInput,
    DraftInput,
    do_create_drafts,
    do_delete_draft,
    do_edit_draft,
    draft_endpoint,
)
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import PathOnly, typed_endpoint
from zerver.models import Draft, UserProfile

_rust_draft_create_result = load_native_contract(
    "ZULIP_RUST_PREPARED_DRAFT_CREATE_RESULT", "PREPARED_DRAFT_CREATE_RESULT_API"
)
_build_prepared_draft_create_result = getattr(
    _rust_draft_create_result, "build_prepared_draft_create_result", None
)


def _draft_create_result(created: list[Draft]) -> dict[str, list[int]]:
    native = _build_prepared_draft_create_result
    if native is not None:
        return native(created)
    return {"ids": [draft.id for draft in created]}


_rust_draft_get_display = load_native_contract(
    "ZULIP_RUST_DRAFT_GET_DISPLAY", "DRAFT_GET_DISPLAY_API"
)
_serialize_prepared_draft_list_rows = getattr(
    _rust_draft_get_display, "serialize_prepared_draft_list_rows", None
)
_build_prepared_draft_list_envelope = getattr(
    _rust_draft_get_display, "build_prepared_draft_list_envelope", None
)


def _serialize_draft_list_rows(user_drafts: QuerySet[Draft]) -> list[dict[str, Any]]:
    if _serialize_prepared_draft_list_rows is not None:
        return _serialize_prepared_draft_list_rows(user_drafts)
    return [draft.to_dict(rust_display_for_get=True) for draft in user_drafts]


def _draft_list_envelope(
    user_drafts: QuerySet[Draft], draft_dicts: list[dict[str, Any]]
) -> dict[str, Any]:
    if _build_prepared_draft_list_envelope is not None:
        return _build_prepared_draft_list_envelope(draft_dicts, user_drafts.count)
    return {"count": user_drafts.count(), "drafts": draft_dicts}


@draft_endpoint
def fetch_drafts(request: HttpRequest, user_profile: UserProfile) -> HttpResponse:
    user_drafts = Draft.objects.filter(user_profile=user_profile).order_by("last_edit_time")
    draft_dicts = _serialize_draft_list_rows(user_drafts)
    return json_success(request, data=_draft_list_envelope(user_drafts, draft_dicts))


@draft_endpoint
@typed_endpoint
def create_drafts(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    drafts: DraftBatchInput,
) -> HttpResponse:
    created_draft_objects = do_create_drafts(drafts, user_profile)
    return json_success(request, data=_draft_create_result(created_draft_objects))


@draft_endpoint
@typed_endpoint
def edit_draft(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    draft: DraftInput,
    draft_id: PathOnly[int],
) -> HttpResponse:
    do_edit_draft(draft_id, draft, user_profile)
    return json_success(request)


@draft_endpoint
def delete_draft(request: HttpRequest, user_profile: UserProfile, *, draft_id: int) -> HttpResponse:
    do_delete_draft(draft_id, user_profile)
    return json_success(request)

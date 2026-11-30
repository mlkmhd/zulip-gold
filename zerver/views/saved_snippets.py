from typing import Annotated, Any, cast

from django.conf import settings
from django.http import HttpRequest, HttpResponse
from pydantic import StringConstraints

from zerver.actions.saved_snippets import (
    do_create_saved_snippet,
    do_delete_saved_snippet,
    do_edit_saved_snippet,
    do_get_saved_snippets,
)
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import PathOnly, typed_endpoint
from zerver.models import SavedSnippet, UserProfile

_native_saved_snippet_get = load_native_contract(
    "ZULIP_RUST_SAVED_SNIPPET_DISPLAY", "SAVED_SNIPPET_DISPLAY_API"
)
_render_prepared_saved_snippet_get_envelope = getattr(
    _native_saved_snippet_get, "render_prepared_saved_snippet_get_envelope", None
)


_native_saved_snippet_create = load_native_contract(
    "ZULIP_RUST_PREPARED_SAVED_SNIPPET_CREATE_RESULT", "PREPARED_SAVED_SNIPPET_EVENT_API"
)
_build_prepared_saved_snippet_create_result = getattr(
    _native_saved_snippet_create, "build_prepared_saved_snippet_create_result", None
)


def _saved_snippet_create_result(snippet_id: int) -> dict[str, int]:
    native = _build_prepared_saved_snippet_create_result
    if native is not None:
        return cast(dict[str, int], native(snippet_id))
    return {"saved_snippet_id": snippet_id}


def _saved_snippet_get_envelope(
    rows: list[dict[str, Any]],
) -> dict[str, list[dict[str, Any]]]:
    if _render_prepared_saved_snippet_get_envelope is not None:
        return _render_prepared_saved_snippet_get_envelope(rows)
    return {"saved_snippets": rows}


def get_saved_snippets(
    request: HttpRequest,
    user_profile: UserProfile,
) -> HttpResponse:
    return json_success(
        request,
        data=_saved_snippet_get_envelope(do_get_saved_snippets(user_profile)),
    )


@typed_endpoint
def create_saved_snippet(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    content: Annotated[
        str,
        StringConstraints(
            min_length=1, max_length=settings.MAX_MESSAGE_LENGTH, strip_whitespace=True
        ),
    ],
    title: Annotated[
        str,
        StringConstraints(
            min_length=1, max_length=SavedSnippet.MAX_TITLE_LENGTH, strip_whitespace=True
        ),
    ],
) -> HttpResponse:
    title = title.strip()
    content = content.strip()
    saved_snippet = do_create_saved_snippet(title, content, user_profile)
    return json_success(request, data=_saved_snippet_create_result(saved_snippet.id))


@typed_endpoint
def edit_saved_snippet(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    content: Annotated[
        str | None,
        StringConstraints(
            min_length=1, max_length=settings.MAX_MESSAGE_LENGTH, strip_whitespace=True
        ),
    ] = None,
    saved_snippet_id: PathOnly[int],
    title: Annotated[
        str | None,
        StringConstraints(
            min_length=1, max_length=SavedSnippet.MAX_TITLE_LENGTH, strip_whitespace=True
        ),
    ] = None,
) -> HttpResponse:
    if title is None and content is None:
        # No changes are requested; exit early to avoid sending a
        # spurious event to clients.
        return json_success(request)

    do_edit_saved_snippet(saved_snippet_id, title, content, user_profile)
    return json_success(request)


def delete_saved_snippet(
    request: HttpRequest,
    user_profile: UserProfile,
    *,
    saved_snippet_id: int,
) -> HttpResponse:
    do_delete_saved_snippet(saved_snippet_id, user_profile)
    return json_success(request)

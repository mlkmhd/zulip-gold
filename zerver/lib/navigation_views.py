from typing import TypedDict, cast

from django.db.models import QuerySet
from django.utils.translation import gettext as _

from zerver.lib.exceptions import ResourceNotFoundError
from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import NavigationView, UserProfile


class NavigationViewDict(TypedDict):
    fragment: str
    is_pinned: bool
    name: str | None


def get_navigation_view(user: UserProfile, fragment: str) -> NavigationView:
    try:
        navigation_view = NavigationView.objects.get(user=user, fragment=fragment)
        return navigation_view
    except NavigationView.DoesNotExist:
        raise ResourceNotFoundError(_("Navigation view does not exist."))


def get_navigation_view_dict(navigation_view: NavigationView) -> NavigationViewDict:
    return NavigationViewDict(
        fragment=navigation_view.fragment,
        is_pinned=navigation_view.is_pinned,
        name=navigation_view.name,
    )


try:
    _rust_navigation_view_display = load_native_contract(
        "ZULIP_RUST_NAVIGATION_VIEW_DISPLAY", "NAVIGATION_VIEW_DISPLAY_API"
    )
except ImportError:
    _rust_navigation_view_display = None

_render_navigation_view_display_rows = getattr(
    _rust_navigation_view_display, "render_navigation_view_display_rows", None
)
_render_prepared_navigation_get_rows = getattr(
    _rust_navigation_view_display, "render_prepared_navigation_get_rows", None
)


_render_prepared_navigation_add_row = getattr(
    _rust_navigation_view_display, "render_prepared_navigation_add_row", None
)
_render_prepared_navigation_update_fields = getattr(
    _rust_navigation_view_display, "render_prepared_navigation_update_fields", None
)


try:
    _navigation_values_backend = load_native_contract(
        "ZULIP_RUST_NAVIGATION_VIEW_DISPLAY", "NAVIGATION_VIEW_VALUES_API"
    )
except ImportError:
    _navigation_values_backend = None

_render_projected_navigation_view_rows = getattr(
    _navigation_values_backend, "render_projected_navigation_view_rows", None
)
_reference_navigation_view_dict = get_navigation_view_dict


class NavigationViewUpdateDict(TypedDict, total=False):
    name: str
    is_pinned: bool


def get_navigation_add_event_dict(view: NavigationView) -> NavigationViewDict:
    if callable(_render_prepared_navigation_add_row) and type(view) is NavigationView:
        row = (view.fragment, view.is_pinned, view.name)
        rendered = _render_prepared_navigation_add_row(row)
        if rendered is not None:
            return cast("NavigationViewDict", rendered)
        return NavigationViewDict(fragment=row[0], is_pinned=row[1], name=row[2])
    return get_navigation_view_dict(view)


def get_navigation_update_event_dict(
    name: str | None, is_pinned: bool | None
) -> NavigationViewUpdateDict:
    if callable(_render_prepared_navigation_update_fields):
        rendered = _render_prepared_navigation_update_fields(name, is_pinned)
        if rendered is not None:
            return cast("NavigationViewUpdateDict", rendered)
    update: NavigationViewUpdateDict = {}
    if name is not None:
        update["name"] = name
    if is_pinned is not None:
        update["is_pinned"] = is_pinned
    return update


def get_navigation_views_for_user(user: UserProfile) -> list[NavigationViewDict]:
    views = NavigationView.objects.filter(user=user)
    render_values = _render_projected_navigation_view_rows
    if (
        render_values is not None
        and is_exact_runtime_type(views, QuerySet)
        and get_navigation_view_dict is _reference_navigation_view_dict
    ):
        fields = views.values_list("fragment", "is_pinned", "name")
        projected = cast("list[NavigationViewDict] | None", render_values(fields))
        if projected is not None:
            return projected
        return [
            NavigationViewDict(fragment=fragment, is_pinned=is_pinned, name=name)
            for fragment, is_pinned, name in fields
        ]

    prepare = _render_prepared_navigation_get_rows
    render = _render_navigation_view_display_rows
    if prepare is not None and callable(render):
        return cast(
            list[NavigationViewDict],
            prepare(views, NavigationView, render, get_navigation_view_dict),
        )
    return [get_navigation_view_dict(view) for view in views]

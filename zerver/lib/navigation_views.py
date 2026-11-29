from typing import TypedDict, cast

from django.utils.translation import gettext as _

from zerver.lib.exceptions import ResourceNotFoundError
from zerver.lib.native_backend import load_native_contract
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


def get_navigation_views_for_user(
    user: UserProfile, *, rust_display_for_get: bool = False
) -> list[NavigationViewDict]:
    navigation_views = NavigationView.objects.filter(user=user)
    if rust_display_for_get and callable(_render_navigation_view_display_rows):
        if _render_prepared_navigation_get_rows is not None:
            return _render_prepared_navigation_get_rows(
                navigation_views,
                NavigationView,
                _render_navigation_view_display_rows,
                get_navigation_view_dict,
            )
        # The queryset already fetches its rows before exposing its iterator.
        views = list(iter(navigation_views))
        if all(type(view) is NavigationView for view in views):
            rows = [(view.fragment, view.is_pinned, view.name) for view in views]
            rendered = _render_navigation_view_display_rows(rows)
            if (
                type(rendered) is list
                and len(rendered) == len(rows)
                and all(type(row) is dict for row in rendered)
            ):
                return rendered
            return [
                NavigationViewDict(fragment=fragment, is_pinned=is_pinned, name=name)
                for fragment, is_pinned, name in rows
            ]
        return [get_navigation_view_dict(view) for view in views]
    return [get_navigation_view_dict(navigation_view) for navigation_view in navigation_views]

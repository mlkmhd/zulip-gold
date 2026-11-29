from typing import cast

from zerver.lib.cache import (
    cache_with_key,
    realm_rendered_description_cache_key,
    realm_text_description_cache_key,
)
from zerver.lib.event_types import RealmUpdateDictData
from zerver.lib.html_to_text import html_to_text
from zerver.lib.markdown import markdown_convert
from zerver.lib.markdown import version as markdown_version
from zerver.lib.native_backend import load_native_contract
from zerver.models import Realm

_DEFAULT_REALM_DESCRIPTION = "<p>The coolest place in the universe.</p>"
_description_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_REALM_DESCRIPTION", "PREPARED_REALM_DESCRIPTION_API"
)
_display_prepared_realm_description = getattr(
    _description_backend, "display_prepared_realm_description", None
)
_build_prepared_realm_description_event = getattr(
    _description_backend, "build_prepared_realm_description_event", None
)


def _display_realm_description(rendered: str) -> str:
    if callable(_display_prepared_realm_description) and type(rendered) is str:
        return cast(str, _display_prepared_realm_description(rendered, _DEFAULT_REALM_DESCRIPTION))
    if rendered == "":
        return _DEFAULT_REALM_DESCRIPTION
    return rendered


def get_realm_description_event_data(description: str, rendered: str) -> RealmUpdateDictData:
    if callable(_build_prepared_realm_description_event):
        return cast(
            RealmUpdateDictData,
            _build_prepared_realm_description_event(description, rendered, RealmUpdateDictData),
        )
    return RealmUpdateDictData(description=description, rendered_description=rendered)


def render_realm_description(description: str, realm: Realm | None = None) -> tuple[str, int]:
    if not description:
        return ("", markdown_version)

    rendered_description = markdown_convert(
        description,
        message_realm=realm,
        no_previews=True,
    ).rendered_content

    return (rendered_description, markdown_version)


@cache_with_key(realm_rendered_description_cache_key, timeout=3600 * 24 * 7)
def get_realm_rendered_description(realm: Realm) -> str:
    if (
        realm.rendered_description is None
        or realm.rendered_description_version is None
        or realm.rendered_description_version < markdown_version
    ):
        rendered_description, version = render_realm_description(realm.description, realm)
        realm.rendered_description = rendered_description
        realm.rendered_description_version = version
        realm.save(update_fields=["rendered_description", "rendered_description_version"])

    return _display_realm_description(realm.rendered_description)


@cache_with_key(realm_text_description_cache_key, timeout=3600 * 24 * 7)
def get_realm_text_description(realm: Realm) -> str:
    html_description = get_realm_rendered_description(realm)
    return html_to_text(html_description, {"p": " | ", "li": " * "})

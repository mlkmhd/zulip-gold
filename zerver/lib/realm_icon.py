from typing import cast

from django.conf import settings
from django.contrib.staticfiles.storage import staticfiles_storage

from zerver.lib.avatar_hash import gravatar_hash
from zerver.lib.event_types import RealmUpdateDictData
from zerver.lib.native_backend import load_native_contract
from zerver.lib.upload import get_uploaded_realm_icon_url
from zerver.models import Realm

_icon_presentation_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_REALM_ICON_PRESENTATION", "PREPARED_REALM_ICON_PRESENTATION_API"
)
populate_prepared_realm_icon_snapshot = getattr(
    _icon_presentation_backend, "populate_prepared_realm_icon_snapshot", None
)
_build_prepared_realm_icon_event = getattr(
    _icon_presentation_backend, "build_prepared_realm_icon_event", None
)


def build_realm_icon_event_data(source: str, url: str) -> RealmUpdateDictData:
    if callable(_build_prepared_realm_icon_event):
        return cast(
            RealmUpdateDictData,
            _build_prepared_realm_icon_event(source, url, RealmUpdateDictData),
        )
    return RealmUpdateDictData(icon_source=source, icon_url=url)


def realm_icon_url(realm: Realm) -> str:
    return get_realm_icon_url(realm)


_source_backend = load_native_contract("ZULIP_RUST_REALM_ICON_SOURCE", "REALM_ICON_SOURCE_API")
_select_realm_icon_source = getattr(_source_backend, "select_realm_icon_source", None)


def get_realm_icon_url(realm: Realm) -> str:
    if callable(_select_realm_icon_source) and type(realm) is Realm:
        kind, configured = _select_realm_icon_source(realm.icon_source, settings)
        if kind == "uploaded":
            return get_uploaded_realm_icon_url(realm.id, realm.icon_version)
        if kind == "gravatar":
            hash_key = gravatar_hash(realm.string_id)
            return f"https://secure.gravatar.com/avatar/{hash_key}?d=identicon"
        if kind == "configured":
            return cast(str, configured)
        assert kind == "static"
        return staticfiles_storage.url("images/default-avatar.png") + "?version=0"

    if realm.icon_source == "U":
        return get_uploaded_realm_icon_url(realm.id, realm.icon_version)
    elif settings.ENABLE_GRAVATAR:
        hash_key = gravatar_hash(realm.string_id)
        return f"https://secure.gravatar.com/avatar/{hash_key}?d=identicon"
    elif settings.DEFAULT_AVATAR_URI is not None:
        return settings.DEFAULT_AVATAR_URI
    else:
        return staticfiles_storage.url("images/default-avatar.png") + "?version=0"

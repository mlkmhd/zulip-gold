from typing import cast

from django.conf import settings
from django.contrib.staticfiles.storage import staticfiles_storage

from zerver.lib.event_types import RealmUpdateDictData
from zerver.lib.native_backend import load_native_contract
from zerver.lib.upload import get_uploaded_realm_logo_url
from zerver.models import Realm

_realm_logo_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_REALM_LOGO_EVENT", "PREPARED_REALM_LOGO_EVENT_API"
)
_build_prepared_realm_logo_event = getattr(
    _realm_logo_backend, "build_prepared_realm_logo_event", None
)
populate_prepared_realm_logo_snapshot = getattr(
    _realm_logo_backend, "populate_prepared_realm_logo_snapshot", None
)


_source_backend = load_native_contract("ZULIP_RUST_REALM_LOGO_SOURCE", "REALM_LOGO_SOURCE_API")
_select_realm_logo_source = getattr(_source_backend, "select_realm_logo_source", None)


def get_realm_logo_source(realm: Realm, night: bool) -> str:
    if callable(_select_realm_logo_source) and type(realm) is Realm and type(night) is bool:
        return cast(
            str,
            _select_realm_logo_source(realm, night, Realm.PLAN_TYPE_LIMITED, Realm.LOGO_DEFAULT),
        )
    if realm.plan_type == Realm.PLAN_TYPE_LIMITED:
        return Realm.LOGO_DEFAULT
    if night:
        return realm.night_logo_source
    return realm.logo_source


def get_realm_logo_url(realm: Realm, night: bool) -> str:
    logo_source = get_realm_logo_source(realm, night)

    if logo_source == Realm.LOGO_UPLOADED:
        if night:
            logo_version = realm.night_logo_version
        else:
            logo_version = realm.logo_version
        return get_uploaded_realm_logo_url(realm.id, logo_version, night)
    if settings.DEFAULT_LOGO_URI is not None:
        return settings.DEFAULT_LOGO_URI
    return staticfiles_storage.url("images/logo/zulip-org-logo.svg") + "?version=0"


def get_realm_logo_data(realm: Realm, night: bool) -> RealmUpdateDictData:
    if callable(_build_prepared_realm_logo_event) and type(night) is bool:
        # Storage and plan defaults still determine the URL in Django. The
        # event source field, unlike the URL, records the stored source.
        url = get_realm_logo_url(realm, night)
        source = realm.night_logo_source if night else realm.logo_source
        return cast(
            RealmUpdateDictData,
            _build_prepared_realm_logo_event(night, url, source, RealmUpdateDictData),
        )
    if night:
        return RealmUpdateDictData(
            night_logo_url=get_realm_logo_url(realm, night),
            night_logo_source=realm.night_logo_source,
        )
    return RealmUpdateDictData(
        logo_url=get_realm_logo_url(realm, night), logo_source=realm.logo_source
    )

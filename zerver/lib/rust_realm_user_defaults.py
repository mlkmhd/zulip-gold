from collections.abc import Callable
from os import environ
from typing import NamedTuple

from django.db import connections, router
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_init, pre_init

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import Realm, RealmUserDefault


class AuthPageUserDefaults(NamedTuple):
    email_address_visibility: int
    emojiset: str


_flag = "ZULIP_RUST_AUTH_PAGE_USER_DEFAULTS_READ"
_contract = "AUTH_PAGE_USER_DEFAULTS_READ_API"
_backend = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_read_native: Callable[[CursorWrapper, int], tuple[int, str] | None] | None = (
    getattr(_backend, "read_auth_page_user_defaults", None)
    if getattr(_backend, _contract, None) == 1
    else None
)


def get_auth_page_user_defaults(realm: Realm) -> AuthPageUserDefaults:
    if (
        _read_native is not None
        and is_exact_runtime_type(realm, Realm)
        and not realm._state.adding
        and not router.routers
        and not pre_init.has_listeners(RealmUserDefault)
        and not post_init.has_listeners(RealmUserDefault)
    ):
        database = router.db_for_read(RealmUserDefault)
        connection = connections[database]
        if connection.vendor == "postgresql" and realm._state.db == database:
            with connection.cursor() as cursor:
                result = _read_native(cursor, realm.id)
            if result is not None:
                return AuthPageUserDefaults(*result)

    defaults = RealmUserDefault.objects.get(realm=realm)
    return AuthPageUserDefaults(defaults.email_address_visibility, defaults.emojiset)

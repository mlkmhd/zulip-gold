from collections.abc import Callable
from os import environ

from django.db import connections, router
from django.db.backends.utils import CursorWrapper

from zerver.lib.native_backend import load_native_contract
from zerver.models import Realm
from zerver.models.realm_audit_logs import AuditLogEventType, RealmAuditLog

_flag = "ZULIP_RUST_DEACTIVATION_NOTICE_READ"
_contract = "DEACTIVATION_NOTICE_READ_API"
_backend = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_scrubbed_native: Callable[[CursorWrapper, int, int], bool] | None = (
    getattr(_backend, "realm_audit_event_exists", None)
    if getattr(_backend, _contract, None) == 1
    else None
)


def realm_data_has_been_scrubbed(realm: Realm) -> bool:
    event_type = AuditLogEventType.REALM_SCRUBBED
    if _scrubbed_native is not None and type(realm) is Realm and not router.routers:
        connection = connections[router.db_for_read(RealmAuditLog)]
        if connection.vendor == "postgresql":
            with connection.cursor() as cursor:
                return _scrubbed_native(cursor, realm.id, event_type)

    return RealmAuditLog.objects.filter(realm=realm, event_type=event_type).exists()

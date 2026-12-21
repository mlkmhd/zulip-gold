import time
from collections.abc import Callable
from os import environ
from typing import Any

from django.conf import settings
from django.contrib.sessions.backends.cached_db import SessionStore as CachedDbSessionStore
from django.contrib.sessions.serializers import JSONSerializer
from django.db.transaction import get_connection
from typing_extensions import override

from zerver.lib.native_backend import load_native_contract

_native_flag = "ZULIP_RUST_SESSION_ENCODING"
_native_backend = (
    load_native_contract(_native_flag, "SESSION_ENCODING_API")
    if environ.get(_native_flag) == "1"
    else None
)
_encode_native: Callable[[bytes, str, int], str] | None = getattr(
    _native_backend, "encode_django_session", None
)


class SessionStore(CachedDbSessionStore):
    """Caching session object which does not leak into the cache.

    django.contrib.sessions.backends.cached_db does write-through to
    the cache and the backing database.  If the database is in a
    transaction, this may leak not-yet-committed changes to the cache,
    which can lead to inconsistent state.  This class wraps changes to
    the session in assertions which enforce that the database cannot
    be in a transaction before writing.

    """

    @override
    def encode(self, session_dict: dict[str, Any]) -> str:
        if (
            _encode_native is not None
            and type(self) is SessionStore
            and self.serializer is JSONSerializer
        ):
            timestamp = int(time.time())
            secret = settings.SECRET_KEY
            if timestamp >= 0 and isinstance(secret, str):
                return _encode_native(self.serializer().dumps(session_dict), secret, timestamp)
        return super().encode(session_dict)

    @override
    def save(self, must_create: bool = False) -> None:
        assert not get_connection().in_atomic_block
        super().save(must_create)

    @override
    def delete(self, session_key: str | None = None) -> None:
        assert not get_connection().in_atomic_block
        super().delete(session_key)

import logging
import time
from collections.abc import Callable
from datetime import datetime
from os import environ
from typing import TYPE_CHECKING, Any

from django.conf import settings
from django.contrib.sessions.backends.base import CreateError, UpdateError
from django.contrib.sessions.backends.cached_db import SessionStore as CachedDbSessionStore
from django.contrib.sessions.serializers import JSONSerializer
from django.core.cache.backends.base import BaseCache
from django.db import (
    DEFAULT_DB_ALIAS,
    DatabaseError,
    IntegrityError,
    connections,
    router,
    transaction,
)
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_save, pre_save
from django.db.transaction import get_connection
from typing_extensions import override

from zerver.lib.native_backend import load_native_contract

_native_flag = "ZULIP_RUST_SESSION_ENCODING"
_decoding_flag = "ZULIP_RUST_SESSION_DECODING"
_persistence_flag = "ZULIP_RUST_SESSION_PERSISTENCE"
_native_backend = (
    load_native_contract(_native_flag, "SESSION_ENCODING_API")
    if environ.get(_native_flag) == "1"
    else None
)
_encode_native: Callable[[bytes, str, int], str] | None = getattr(
    _native_backend, "encode_django_session", None
)
_decoding_backend = (
    load_native_contract(_decoding_flag, "SESSION_DECODING_API")
    if environ.get(_decoding_flag) == "1"
    else None
)
_decode_native: Callable[[str, str], bytes | None] | None = (
    getattr(_decoding_backend, "decode_django_session", None)
    if getattr(_decoding_backend, "SESSION_DECODING_API", None) == 1
    else None
)
_persistence_backend = (
    load_native_contract(_persistence_flag, "SESSION_PERSISTENCE_API")
    if environ.get(_persistence_flag) == "1"
    else None
)
_save_session_native: Callable[[CursorWrapper, str, str, datetime, bool], bool] | None = (
    getattr(_persistence_backend, "save_django_session", None)
    if getattr(_persistence_backend, "SESSION_PERSISTENCE_API", None) == 1
    else None
)
logger = logging.getLogger("django.contrib.sessions")


class SessionStore(CachedDbSessionStore):
    """Caching session object which does not leak into the cache.

    django.contrib.sessions.backends.cached_db does write-through to
    the cache and the backing database.  If the database is in a
    transaction, this may leak not-yet-committed changes to the cache,
    which can lead to inconsistent state.  This class wraps changes to
    the session in assertions which enforce that the database cannot
    be in a transaction before writing.

    """

    if TYPE_CHECKING:
        _cache: BaseCache
        _session: dict[str, Any]

        def _get_session(self, no_load: bool = False) -> dict[str, Any]: ...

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
    def decode(self, session_data: bytes | str) -> dict[str, Any]:
        if (
            _decode_native is not None
            and type(self) is SessionStore
            and self.serializer is JSONSerializer
            and self.key_salt == "django.contrib.sessions.SessionStore"
            and isinstance(session_data, str)
            and isinstance(settings.SECRET_KEY, str)
        ):
            payload = _decode_native(session_data, settings.SECRET_KEY)
            if payload is not None:
                try:
                    return self.serializer().loads(payload)
                except Exception:
                    pass
        return super().decode(session_data)

    @override
    def save(self, must_create: bool = False) -> None:
        assert not get_connection().in_atomic_block
        if not self._save_native(must_create):
            super().save(must_create)
            return
        try:
            self._cache.set(self.cache_key, self._session, self.get_expiry_age())
        except Exception:
            logger.exception("Error saving to cache (%s)", self._cache)

    def _save_native(self, must_create: bool) -> bool:
        save_native = _save_session_native
        if (
            save_native is None
            or type(self) is not SessionStore
            or connections[DEFAULT_DB_ALIAS].vendor != "postgresql"
            or self.model is not CachedDbSessionStore.get_model_class()
            or pre_save.has_listeners(self.model)
            or post_save.has_listeners(self.model)
        ):
            return False
        if self.session_key is None:
            self.create()
            return True
        data = self._get_session(no_load=must_create)
        obj = self.create_model_instance(data)
        if router.db_for_write(self.model, instance=obj) != DEFAULT_DB_ALIAS:
            return False
        try:
            with transaction.atomic(), connections[DEFAULT_DB_ALIAS].cursor() as cursor:
                saved = save_native(
                    cursor, obj.session_key, obj.session_data, obj.expire_date, must_create
                )
                if not must_create and not saved:
                    raise DatabaseError("Forced update did not affect any rows.")
        except IntegrityError:
            if must_create:
                raise CreateError
            raise
        except DatabaseError:
            if not must_create:
                raise UpdateError
            raise
        return True

    @override
    def delete(self, session_key: str | None = None) -> None:
        assert not get_connection().in_atomic_block
        super().delete(session_key)

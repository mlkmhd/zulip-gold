import logging
import time
from collections.abc import Callable
from datetime import datetime
from os import environ
from typing import TYPE_CHECKING, Any

from asgiref.sync import sync_to_async
from django.conf import settings
from django.contrib.sessions.backends import base as session_base
from django.contrib.sessions.backends.base import CreateError, UpdateError
from django.contrib.sessions.backends.cached_db import SessionStore as DjangoCachedDbSessionStore
from django.contrib.sessions.serializers import JSONSerializer
from django.core.cache.backends.base import BaseCache
from django.core.exceptions import SuspiciousOperation
from django.db import (
    DEFAULT_DB_ALIAS,
    DatabaseError,
    IntegrityError,
    connections,
    router,
    transaction,
)
from django.db.backends.utils import CursorWrapper
from django.db.models.deletion import Collector
from django.db.models.signals import post_init, post_save, pre_init, pre_save
from django.db.transaction import get_connection
from django.utils.timezone import now as timezone_now
from typing_extensions import override

from zerver.lib.native_backend import load_native_contract

if TYPE_CHECKING:
    from django.contrib.sessions.base_session import AbstractBaseSession

    class CachedDbSessionStore(DjangoCachedDbSessionStore):
        # django-stubs omits the database lookups used on a cache miss.
        def _get_session_from_db(self) -> AbstractBaseSession | None: ...
        async def _aget_session_from_db(self) -> AbstractBaseSession | None: ...

else:
    CachedDbSessionStore = DjangoCachedDbSessionStore

_native_flag = "ZULIP_RUST_SESSION_ENCODING"
_decoding_flag = "ZULIP_RUST_SESSION_DECODING"
_persistence_flag = "ZULIP_RUST_SESSION_PERSISTENCE"
_database_read_flag = "ZULIP_RUST_SESSION_DATABASE_READ"
_database_delete_flag = "ZULIP_RUST_SESSION_DATABASE_DELETE"
_expired_cleanup_flag = "ZULIP_RUST_SESSION_EXPIRED_CLEANUP"
_save_async_sessions = environ.get("ZULIP_RUST_SESSION_ASYNC_PERSISTENCE") == "1"
_read_async_sessions = environ.get("ZULIP_RUST_SESSION_ASYNC_DATABASE_READ") == "1"
_delete_async_sessions = environ.get("ZULIP_RUST_SESSION_ASYNC_DATABASE_DELETE") == "1"
_reserve_session_key = environ.get("ZULIP_RUST_SESSION_KEY_RESERVATION") == "1"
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
_database_read_backend = (
    load_native_contract(_database_read_flag, "SESSION_DATABASE_READ_API")
    if environ.get(_database_read_flag) == "1"
    else None
)
_load_session_native: (
    Callable[[CursorWrapper, str, datetime], tuple[str, str, datetime] | None] | None
) = (
    getattr(_database_read_backend, "load_django_session", None)
    if getattr(_database_read_backend, "SESSION_DATABASE_READ_API", None) == 1
    else None
)
_database_delete_backend = (
    load_native_contract(_database_delete_flag, "SESSION_DATABASE_DELETE_API")
    if environ.get(_database_delete_flag) == "1"
    else None
)
_delete_session_native: Callable[[CursorWrapper, str], None] | None = (
    getattr(_database_delete_backend, "delete_django_session", None)
    if getattr(_database_delete_backend, "SESSION_DATABASE_DELETE_API", None) == 1
    else None
)
_expired_cleanup_contract = "SESSION_EXPIRED_CLEANUP_API"
_expired_cleanup_backend = (
    load_native_contract(_expired_cleanup_flag, _expired_cleanup_contract)
    if environ.get(_expired_cleanup_flag) == "1"
    else None
)
_clear_expired_native: Callable[[CursorWrapper, datetime], None] | None = (
    getattr(_expired_cleanup_backend, "clear_expired_django_sessions", None)
    if getattr(_expired_cleanup_backend, _expired_cleanup_contract, None) == 1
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
        async def _aget_session(self, no_load: bool = False) -> dict[str, Any]: ...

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

    def _try_load_native_session(
        self, key: str | None, now: datetime
    ) -> "tuple[bool, AbstractBaseSession | None]":
        load_native = _load_session_native
        if (
            load_native is None
            or type(self) is not SessionStore
            or type(key) is not str
            or router.routers
            or self.model is not CachedDbSessionStore.get_model_class()
            or pre_init.has_listeners(self.model)
            or post_init.has_listeners(self.model)
        ):
            return False, None

        connection = connections[DEFAULT_DB_ALIAS]
        if connection.vendor != "postgresql":
            return False, None
        try:
            with connection.cursor() as cursor:
                row = load_native(cursor, key, now)
        except SuspiciousOperation as error:
            logging.getLogger(f"django.security.{type(error).__name__}").warning(str(error))
            row = None
        if row is None:
            return True, None
        return True, self.model.from_db(
            DEFAULT_DB_ALIAS, ["session_key", "session_data", "expire_date"], list(row)
        )

    @override
    def _get_session_from_db(self) -> "AbstractBaseSession | None":
        if _load_session_native is not None:
            handled, session = self._try_load_native_session(self.session_key, timezone_now())
            if handled:
                if session is None:
                    self._session_key = None
                return session
        return super()._get_session_from_db()

    @override
    async def _aget_session_from_db(self) -> "AbstractBaseSession | None":
        if _read_async_sessions and _load_session_native is not None and type(self) is SessionStore:
            handled, session = await sync_to_async(
                self._try_load_native_session, thread_sensitive=True
            )(self.session_key, timezone_now())
            if handled:
                if session is None:
                    self._session_key = None
                return session
        return await super()._aget_session_from_db()

    def _can_reserve_session_key(self) -> bool:
        return (
            _reserve_session_key
            and _save_session_native is not None
            and self._can_save_native()
            and not router.routers
            and connections[DEFAULT_DB_ALIAS].get_autocommit()
        )

    @override
    def create(self) -> None:
        if not self._can_reserve_session_key():
            super().create()
            return

        # A cache-only key is still occupied. PostgreSQL reserves candidates
        # atomically when the create-only save inserts the session row.
        while True:
            key = session_base.get_random_string(32, session_base.VALID_KEY_CHARS)
            if self.cache_key_prefix + key in self._cache:
                continue
            self._session_key = key
            try:
                self.save(must_create=True)
            except CreateError:
                continue
            self.modified = True
            return

    @override
    async def acreate(self) -> None:
        if (
            not _save_async_sessions
            or not _reserve_session_key
            or _save_session_native is None
            or type(self) is not SessionStore
            or not await sync_to_async(self._can_reserve_session_key, thread_sensitive=True)()
        ):
            await super().acreate()
            return

        while True:
            key = session_base.get_random_string(32, session_base.VALID_KEY_CHARS)
            if await self._cache.ahas_key(self.cache_key_prefix + key):
                continue
            self._session_key = key
            try:
                await self.asave(must_create=True)
            except CreateError:
                continue
            self.modified = True
            return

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

    @override
    async def asave(self, must_create: bool = False) -> None:
        if (
            not _save_async_sessions
            or _save_session_native is None
            or router.routers
            or not self._can_save_native()
        ):
            await super().asave(must_create)
            return

        if self.session_key is None:
            await self.acreate()
        else:
            data = await self._aget_session(no_load=must_create)
            obj = await self.acreate_model_instance(data)
            await sync_to_async(self._save_prepared_async_session, thread_sensitive=True)(
                obj, must_create
            )
        try:
            await self._cache.aset(
                await self.acache_key(), self._session, await self.aget_expiry_age()
            )
        except Exception:
            logger.exception("Error saving to cache (%s)", self._cache)

    def _can_save_native(self) -> bool:
        return (
            type(self) is SessionStore
            and connections[DEFAULT_DB_ALIAS].vendor == "postgresql"
            and self.model is CachedDbSessionStore.get_model_class()
            and not pre_save.has_listeners(self.model)
            and not post_save.has_listeners(self.model)
        )

    def _save_native(self, must_create: bool) -> bool:
        if _save_session_native is None or not self._can_save_native():
            return False
        if self.session_key is None:
            self.create()
            return True
        data = self._get_session(no_load=must_create)
        obj = self.create_model_instance(data)
        if router.db_for_write(self.model, instance=obj) != DEFAULT_DB_ALIAS:
            return False
        self._write_prepared_session(obj, must_create, DEFAULT_DB_ALIAS, native=True)
        return True

    def _save_prepared_async_session(self, obj: "AbstractBaseSession", must_create: bool) -> None:
        using = router.db_for_write(self.model, instance=obj)
        native = (
            using == DEFAULT_DB_ALIAS
            and self._can_save_native()
            and connections[using].get_autocommit()
        )
        self._write_prepared_session(obj, must_create, using, native=native)

    def _write_prepared_session(
        self, obj: "AbstractBaseSession", must_create: bool, using: str, *, native: bool
    ) -> None:
        save_native = _save_session_native if native else None
        try:
            with transaction.atomic(using=using, durable=save_native is not None):
                if save_native is None:
                    obj.save(force_insert=must_create, force_update=not must_create, using=using)
                else:
                    with connections[using].cursor() as cursor:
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

    def _try_delete_native_session(self, key: str | None) -> bool:
        delete_native = _delete_session_native
        if (
            delete_native is None
            or type(self) is not SessionStore
            or type(key) is not str
            or not self._can_fast_delete_session_rows(self.model)
            or pre_init.has_listeners(self.model)
            or post_init.has_listeners(self.model)
        ):
            return False

        connection = connections[DEFAULT_DB_ALIAS]
        if connection.vendor != "postgresql" or not connection.get_autocommit():
            return False
        with connection.cursor() as cursor:
            delete_native(cursor, key)
        return True

    @override
    def delete(self, session_key: str | None = None) -> None:
        assert not get_connection().in_atomic_block
        key = self.session_key if session_key is None else session_key
        if key is not None and self._try_delete_native_session(key):
            self._cache.delete(self.cache_key_prefix + key)
        else:
            super().delete(session_key)

    @override
    async def adelete(self, session_key: str | None = None) -> None:
        key = self.session_key if session_key is None else session_key
        if (
            _delete_async_sessions
            and _delete_session_native is not None
            and type(self) is SessionStore
            and type(key) is str
            and await sync_to_async(self._try_delete_native_session, thread_sensitive=True)(key)
        ):
            await self._cache.adelete(self.cache_key_prefix + key)
        else:
            await super().adelete(session_key)

    @staticmethod
    def _can_fast_delete_session_rows(model: "type[AbstractBaseSession]") -> bool:
        return (
            not router.routers
            and model is CachedDbSessionStore.get_model_class()
            and Collector(using=DEFAULT_DB_ALIAS).can_fast_delete(model._default_manager.all())
        )

    @classmethod
    def _try_clear_expired_native(cls, cutoff: datetime) -> bool:
        clear_native = _clear_expired_native
        if (
            clear_native is None
            or cls is not SessionStore
            or not cls._can_fast_delete_session_rows(cls.get_model_class())
        ):
            return False
        connection = connections[DEFAULT_DB_ALIAS]
        if connection.vendor != "postgresql":
            return False

        with (
            transaction.atomic(using=DEFAULT_DB_ALIAS, savepoint=False),
            connection.cursor() as cursor,
        ):
            clear_native(cursor, cutoff)
        return True

    @classmethod
    @override
    def clear_expired(cls) -> None:
        if _clear_expired_native is None or not cls._try_clear_expired_native(timezone_now()):
            super().clear_expired()

    @classmethod
    @override
    async def aclear_expired(cls) -> None:
        if (
            _clear_expired_native is None
            or cls is not SessionStore
            or not await sync_to_async(cls._try_clear_expired_native, thread_sensitive=True)(
                timezone_now()
            )
        ):
            await super().aclear_expired()

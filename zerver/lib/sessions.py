import logging
from collections.abc import Callable, Generator, Iterator, Mapping
from contextlib import closing
from datetime import timedelta
from importlib import import_module
from itertools import islice
from os import environ
from typing import Any, Protocol, cast

from django.conf import settings
from django.contrib.auth import SESSION_KEY, get_user_model
from django.contrib.auth.models import AnonymousUser
from django.contrib.sessions.backends.base import SessionBase
from django.contrib.sessions.models import Session
from django.db import DEFAULT_DB_ALIAS, connections, router
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_init, pre_init
from django.http import HttpRequest
from django.utils.functional import LazyObject
from django.utils.timezone import now as timezone_now

from zerver.lib.cache import cache_get_many, user_profile_narrow_by_id_cache_key
from zerver.lib.native_backend import load_native_contract
from zerver.lib.request import RequestNotes
from zerver.lib.safe_session_cached_db import SessionStore as SafeCachedSessionStore
from zerver.lib.timestamp import datetime_to_timestamp, timestamp_to_datetime
from zerver.models import Realm, UserProfile
from zerver.models.users import get_user_profile_narrow_by_id


class SessionEngine(Protocol):
    SessionStore: type[SessionBase]


session_engine = cast(SessionEngine, import_module(settings.SESSION_ENGINE))
_revocation_scan_flag = "ZULIP_RUST_SESSION_REVOCATION_SCAN"
_revocation_scan_contract = "SESSION_REVOCATION_SCAN_API"
_revocation_scan_backend = (
    load_native_contract(_revocation_scan_flag, _revocation_scan_contract)
    if environ.get(_revocation_scan_flag) == "1"
    else None
)
_start_revocation_scan: Callable[[CursorWrapper, bool], None] | None = (
    getattr(_revocation_scan_backend, "scan_django_sessions_for_revocation", None)
    if getattr(_revocation_scan_backend, _revocation_scan_contract, None) == 1
    else None
)
_read_revocation_status: Callable[[CursorWrapper, list[int]], dict[int, bool]] | None = (
    getattr(_revocation_scan_backend, "read_session_revocation_account_status", None)
    if getattr(_revocation_scan_backend, "SESSION_REVOCATION_ACCOUNT_STATUS_API", None) == 1
    else None
)
_read_revocation_realm_members: Callable[[CursorWrapper, int], set[int]] | None = (
    getattr(_revocation_scan_backend, "read_session_revocation_realm_members", None)
    if getattr(_revocation_scan_backend, "SESSION_REVOCATION_REALM_MEMBERS_API", None) == 1
    else None
)
_revocation_batch_size = 2000


def get_session_dict_user(session_dict: Mapping[str, int]) -> int | None:
    # Compare django.contrib.auth._get_user_session_key
    try:
        pk = get_user_model()._meta.pk
        return pk.to_python(session_dict[SESSION_KEY])
    except KeyError:
        return None


def get_session_user_id(session: Session) -> int | None:
    return get_session_dict_user(session.get_decoded())


def user_sessions(user_profile: UserProfile) -> list[Session]:
    return [s for s in Session.objects.all() if get_session_user_id(s) == user_profile.id]


def delete_session(session: Session) -> None:
    _delete_session_key(session.session_key)


def _delete_session_key(key: str) -> None:
    session_engine.SessionStore(key).delete()


def _iter_revocation_candidates(
    *, include_user: bool
) -> Generator[tuple[str, int | None], None, None]:
    scan = _start_revocation_scan
    connection = connections[DEFAULT_DB_ALIAS]
    if (
        scan is None
        or session_engine.SessionStore is not SafeCachedSessionStore
        or router.routers
        or connection.vendor != "postgresql"
        or pre_init.has_listeners(Session)
        or post_init.has_listeners(Session)
    ):
        for session in Session.objects.iterator():
            yield session.session_key, get_session_user_id(session) if include_user else None
        return

    decoder = Session.get_session_store_class()().decode if include_user else None
    cursor_factory = (
        connection.cursor
        if connection.settings_dict.get("DISABLE_SERVER_SIDE_CURSORS")
        else connection.chunked_cursor
    )
    # Match the ORM iterator's default batch size and keep one database snapshot.
    with cursor_factory() as cursor:
        scan(cursor, include_user)
        while rows := cursor.fetchmany(_revocation_batch_size):
            for row in rows:
                yield (
                    row[0],
                    get_session_dict_user(decoder(row[1])) if decoder is not None else None,
                )


def delete_user_sessions(user_profile: UserProfile) -> None:
    for key, user_id in _iter_revocation_candidates(include_user=True):
        if user_id == user_profile.id:
            _delete_session_key(key)


def _realm_user_ids_for_revocation(realm: Realm) -> set[int]:
    read_members = _read_revocation_realm_members
    connection = connections[DEFAULT_DB_ALIAS]
    if (
        read_members is not None
        and session_engine.SessionStore is SafeCachedSessionStore
        and not router.routers
        and connection.vendor == "postgresql"
        and type(realm) is Realm
        and type(realm.id) is int
        and -(2**31) <= realm.id < 2**31
    ):
        with connection.cursor() as cursor:
            return read_members(cursor, realm.id)
    return set(UserProfile.objects.filter(realm=realm).values_list("id", flat=True))


def delete_realm_user_sessions(realm: Realm) -> None:
    realm_user_ids = _realm_user_ids_for_revocation(realm)
    for key, user_id in _iter_revocation_candidates(include_user=True):
        if user_id in realm_user_ids:
            _delete_session_key(key)


def delete_all_user_sessions() -> None:
    for key, _ in _iter_revocation_candidates(include_user=False):
        _delete_session_key(key)


def _session_account_deactivated(user_id: int) -> bool:
    user = get_user_profile_narrow_by_id(user_id)
    return not user.is_active or user.realm.deactivated


def _resolve_deactivated_session_batch(
    candidates: list[tuple[str, int | None]],
    read_status: Callable[[CursorWrapper, list[int]], dict[int, bool]],
) -> Iterator[tuple[str, int, bool]]:
    cache_keys = {
        user_id: user_profile_narrow_by_id_cache_key(user_id)
        for _, user_id in candidates
        if type(user_id) is int and -(2**31) <= user_id < 2**31
    }
    cached_profiles = cache_get_many(list(cache_keys.values())) if cache_keys else {}
    states: dict[int, bool] = {}
    uncached = []
    for user_id, key in cache_keys.items():
        cached = cached_profiles.get(key)
        if cached is None:
            uncached.append(user_id)
        elif isinstance(cached, tuple) and len(cached) == 1 and isinstance(cached[0], UserProfile):
            user = cached[0]
            states[user_id] = not user.is_active or user.realm.deactivated

    if uncached:
        with connections[DEFAULT_DB_ALIAS].cursor() as cursor:
            states.update(read_status(cursor, uncached))

    for key, user_id in candidates:
        if user_id is not None:
            if user_id not in states:
                # Preserve the cached Django lookup and its missing-account error.
                states[user_id] = _session_account_deactivated(user_id)
            yield key, user_id, states[user_id]


def _iter_deactivated_session_states() -> Iterator[tuple[str, int, bool]]:
    candidates = _iter_revocation_candidates(include_user=True)
    read_status = _read_revocation_status
    if (
        read_status is None
        or session_engine.SessionStore is not SafeCachedSessionStore
        or router.routers
        or connections[DEFAULT_DB_ALIAS].vendor != "postgresql"
        or any(
            signal.has_listeners(model)
            for signal in (pre_init, post_init)
            for model in (UserProfile, Realm)
        )
    ):
        for key, user_id in candidates:
            if user_id is not None:
                yield key, user_id, _session_account_deactivated(user_id)
        return

    with closing(candidates):
        while True:
            batch: list[tuple[str, int | None]] = []
            try:
                batch.extend(islice(candidates, _revocation_batch_size))
            except Exception:
                # Revoke sessions already read before propagating a scan or decoding failure.
                yield from _resolve_deactivated_session_batch(batch, read_status)
                raise
            if not batch:
                return
            yield from _resolve_deactivated_session_batch(batch, read_status)


def delete_all_deactivated_user_sessions() -> None:
    for key, user_id, deactivated in _iter_deactivated_session_states():
        if deactivated:
            logging.info("Deactivating session for deactivated user %s", user_id)
            _delete_session_key(key)


def set_expirable_session_var(
    session: SessionBase, var_name: str, var_value: Any, expiry_seconds: int
) -> None:
    expire_at = datetime_to_timestamp(timezone_now() + timedelta(seconds=expiry_seconds))
    session[var_name] = {"value": var_value, "expire_at": expire_at}


def get_expirable_session_var(
    session: SessionBase, var_name: str, default_value: Any = None, delete: bool = False
) -> Any:
    if var_name not in session:
        return default_value

    try:
        value, expire_at = (session[var_name]["value"], session[var_name]["expire_at"])
    except (KeyError, TypeError):
        logging.warning("get_expirable_session_var: error getting %s", var_name, exc_info=True)
        return default_value

    if timestamp_to_datetime(expire_at) < timezone_now():
        del session[var_name]
        return default_value

    if delete:
        del session[var_name]
    return value


def narrow_request_user(
    request: HttpRequest, *, user_id: int | None = None
) -> UserProfile | AnonymousUser:
    # In Tornado and other performance-critical paths, we want to not
    # load the extremely wide default UserProfile select_related.  We
    # respect the request.user if it has been explicitly set already,
    # and otherwise perform a cached lookup of a much narrower view of
    # the UserProfile; this is faster than the normal UserProfile both
    # for cache misses (1.8ms vs 15ms) and cache hits (147μs vs
    # 387μs).  We fill the requester_for_logs to skip a session and
    # user memcached fetch when writing the log lines.
    if not isinstance(request.user, LazyObject):
        return request.user  # nocoverage

    if user_id is None:
        user_id = get_session_dict_user(request.session)
    if user_id is None:
        return AnonymousUser()  # nocoverage

    try:
        request.user = get_user_profile_narrow_by_id(user_id)
        RequestNotes.get_notes(
            request
        ).requester_for_logs = request.user.format_requester_for_logs()
    except UserProfile.DoesNotExist:  # nocoverage
        request.user = AnonymousUser()

    return request.user

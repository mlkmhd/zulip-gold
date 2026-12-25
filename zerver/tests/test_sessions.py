from collections.abc import Callable
from datetime import timedelta
from typing import Any
from unittest import mock, skipUnless

import time_machine
from django.conf import settings
from django.contrib.auth import SESSION_KEY
from django.contrib.sessions.backends.base import CreateError, UpdateError
from django.contrib.sessions.backends.cached_db import SessionStore as DjangoSessionStore
from django.contrib.sessions.models import Session
from django.core.cache import caches
from django.core.management import call_command
from django.db import DatabaseError
from django.db.models.signals import pre_delete
from django.test import SimpleTestCase, TransactionTestCase
from django.utils.timezone import now as timezone_now
from typing_extensions import override

from zerver.actions.create_realm import do_create_realm
from zerver.actions.realm_settings import do_set_realm_property
from zerver.actions.users import change_user_is_active
from zerver.lib import safe_session_cached_db
from zerver.lib import sessions as session_actions
from zerver.lib.cache import cache_delete, user_profile_narrow_by_id_cache_key
from zerver.lib.create_user import create_user
from zerver.lib.sessions import (
    delete_all_deactivated_user_sessions,
    delete_all_user_sessions,
    delete_realm_user_sessions,
    delete_session,
    delete_user_sessions,
    get_expirable_session_var,
    set_expirable_session_var,
    user_sessions,
)
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Realm, UserProfile
from zerver.models.realms import get_realm


class TestCachedSessionEncoding(SimpleTestCase):
    def test_native_envelope_is_readable_by_django(self) -> None:
        native_encode = safe_session_cached_db._encode_native
        if native_encode is None:
            self.skipTest("Rust session encoding is disabled")

        store = safe_session_cached_db.SessionStore()
        django_store = DjangoSessionStore()
        session = {
            "_auth_user_id": "42",
            "_auth_user_backend": "zproject.backends.EmailAuthBackend",
            "payload": "فارسی " * 100,
        }
        with mock.patch.object(
            safe_session_cached_db, "_encode_native", wraps=native_encode
        ) as encode:
            signed = store.encode(session)
            encode.assert_called_once()
        self.assertTrue(signed.startswith("."))
        self.assertEqual(django_store.decode(signed), session)
        self.assertEqual(store.decode(django_store.encode(session)), session)

    def test_native_decodes_django_sessions(self) -> None:
        native_decode = safe_session_cached_db._decode_native
        if native_decode is None:
            self.skipTest("Rust session decoding is disabled")

        store = safe_session_cached_db.SessionStore()
        django_store = DjangoSessionStore()
        sessions = ({"data": "a"}, {"data": "فارسی " * 100})
        with mock.patch.object(
            safe_session_cached_db, "_decode_native", wraps=native_decode
        ) as decode:
            for session in sessions:
                self.assertEqual(store.decode(django_store.encode(session)), session)
            self.assertEqual(decode.call_count, len(sessions))

    def test_native_decode_uses_django_fallback_for_rotated_and_invalid_signatures(self) -> None:
        native_decode = safe_session_cached_db._decode_native
        if native_decode is None:
            self.skipTest("Rust session decoding is disabled")

        store = safe_session_cached_db.SessionStore()
        django_store = DjangoSessionStore()
        session = {"old": "value"}
        with self.settings(SECRET_KEY="previous-session-key"):
            signed = django_store.encode(session)
        with self.settings(
            SECRET_KEY="current-session-key", SECRET_KEY_FALLBACKS=["previous-session-key"]
        ):
            with mock.patch.object(
                safe_session_cached_db, "_decode_native", wraps=native_decode
            ) as decode:
                self.assertEqual(store.decode(signed), session)
                decode.assert_called_once()
            with self.assertLogs("django.security.SuspiciousSession", level="WARNING"):
                self.assertEqual(store.decode(signed + "bad"), {})


@skipUnless(
    safe_session_cached_db._save_session_native is not None, "Rust session persistence is disabled"
)
class TestCachedSessionPersistence(TransactionTestCase):
    async def test_native_async_create_update_and_rotate(self) -> None:
        store = safe_session_cached_db.SessionStore()
        self.addCleanup(store.delete)
        cache = caches[settings.SESSION_CACHE_ALIAS]
        await store.aset("value", "first")

        with (
            mock.patch.object(safe_session_cached_db, "_save_async_sessions", True),
            mock.patch.object(
                safe_session_cached_db,
                "_save_session_native",
                wraps=safe_session_cached_db._save_session_native,
            ) as write,
        ):
            await store.asave()
            first_key = store.session_key
            first_cache_key = await store.acache_key()
            await store.aset("value", "second")
            await store.asave()
            await store.acycle_key()
            self.assertEqual([call.args[-1] for call in write.call_args_list], [True, False, True])

        self.assertNotEqual(store.session_key, first_key)
        self.assertFalse(await Session.objects.filter(session_key=first_key).aexists())
        self.assertIsNone(await cache.aget(first_cache_key))
        cache_key = await store.acache_key()
        self.assertEqual(await cache.aget(cache_key), {"value": "second"})
        await cache.adelete(cache_key)
        self.assertEqual(await DjangoSessionStore(store.session_key).aget("value"), "second")

    async def test_native_async_key_reservation_retries_database_and_cache_collisions(self) -> None:
        store = safe_session_cached_db.SessionStore()
        self.addCleanup(store.delete)
        await store.aset("value", "retain on rotation")
        await store.asave()
        old_key = store.session_key
        cache_only, expired, available = "c" * 32, "d" * 32, "e" * 32
        cached_key = store.cache_key_prefix + cache_only
        await store._cache.aset(cached_key, {"value": "cache only"})
        self.addCleanup(store._cache.delete, cached_key)
        await Session.objects.acreate(
            session_key=expired,
            session_data="preserve expired row",
            expire_date=timezone_now() - timedelta(days=1),
        )

        with (
            mock.patch.object(safe_session_cached_db, "_save_async_sessions", True),
            mock.patch.object(safe_session_cached_db, "_reserve_session_key", True),
            mock.patch(
                "django.contrib.sessions.backends.base.get_random_string",
                side_effect=[cache_only, expired, available],
            ),
            mock.patch.object(store, "aexists", wraps=store.aexists) as exists,
            mock.patch.object(
                safe_session_cached_db,
                "_save_session_native",
                wraps=safe_session_cached_db._save_session_native,
            ) as save,
        ):
            await store.acycle_key()
            exists.assert_not_awaited()
            self.assertEqual([call.args[1] for call in save.call_args_list], [expired, available])

        self.assertEqual(store.session_key, available)
        self.assertFalse(await Session.objects.filter(session_key=old_key).aexists())
        self.assertEqual(
            (await Session.objects.aget(session_key=expired)).session_data, "preserve expired row"
        )
        self.assertEqual(await store._cache.aget(cached_key), {"value": "cache only"})
        self.assertEqual(await DjangoSessionStore(available).aget("value"), "retain on rotation")

    def test_create_update_and_rotate_session(self) -> None:
        store = safe_session_cached_db.SessionStore()
        self.addCleanup(store.delete)
        store["value"] = "first"
        with mock.patch.object(
            safe_session_cached_db,
            "_save_session_native",
            wraps=safe_session_cached_db._save_session_native,
        ) as write:
            store.save()
            store["value"] = "second"
            store.save()
            first_key = store.session_key
            store.cycle_key()
            self.assertEqual([call.args[-1] for call in write.call_args_list], [True, False, True])
        assert store.session_key is not None
        self.assertNotEqual(store.session_key, first_key)
        self.assertFalse(Session.objects.filter(session_key=first_key).exists())
        self.assertEqual(store._cache.get(store.cache_key), {"value": "second"})
        store._cache.delete(store.cache_key)
        self.assertEqual(DjangoSessionStore(store.session_key)["value"], "second")

    def test_native_key_reservation_retries_database_and_cache_collisions(self) -> None:
        store = safe_session_cached_db.SessionStore()
        store["value"] = "retain on rotation"
        store.save()
        self.addCleanup(store.delete)
        old_key = store.session_key
        cache_only, expired, available = "c" * 32, "d" * 32, "e" * 32
        cached_key = store.cache_key_prefix + cache_only
        store._cache.set(cached_key, {"value": "cache only"})
        self.addCleanup(store._cache.delete, cached_key)
        Session.objects.create(
            session_key=expired,
            session_data="preserve expired row",
            expire_date=timezone_now() - timedelta(days=1),
        )

        with (
            mock.patch.object(safe_session_cached_db, "_reserve_session_key", True),
            mock.patch(
                "django.contrib.sessions.backends.base.get_random_string",
                side_effect=[cache_only, expired, available],
            ),
            mock.patch.object(store, "exists", wraps=store.exists) as exists,
            mock.patch.object(
                safe_session_cached_db,
                "_save_session_native",
                wraps=safe_session_cached_db._save_session_native,
            ) as save,
        ):
            store.cycle_key()
            exists.assert_not_called()
            self.assertEqual([call.args[1] for call in save.call_args_list], [expired, available])

        self.assertEqual(store.session_key, available)
        self.assertFalse(Session.objects.filter(session_key=old_key).exists())
        self.assertEqual(
            Session.objects.get(session_key=expired).session_data, "preserve expired row"
        )
        self.assertEqual(store._cache.get(cached_key), {"value": "cache only"})
        self.assertEqual(DjangoSessionStore(available)["value"], "retain on rotation")

    def test_failed_write_does_not_change_cache(self) -> None:
        store = safe_session_cached_db.SessionStore()
        store["value"] = "existing"
        store.save()
        self.addCleanup(store.delete)
        key = store.session_key
        assert key is not None
        conflict = safe_session_cached_db.SessionStore(key)
        conflict["value"] = "conflict"
        with self.assertRaises(CreateError):
            conflict.save(must_create=True)
        self.assertEqual(store._cache.get(store.cache_key), {"value": "existing"})

        store.delete()
        store["value"] = "concurrent delete"
        with self.assertRaises(UpdateError):
            store.save()
        self.assertFalse(Session.objects.filter(session_key=key).exists())
        self.assertIsNone(store._cache.get(store.cache_key))


@skipUnless(
    safe_session_cached_db._load_session_native is not None,
    "Rust session database read is disabled",
)
class TestCachedSessionDatabaseRead(TransactionTestCase):
    def test_native_cache_miss_reads_and_fills_cache(self) -> None:
        source = DjangoSessionStore()
        self.addCleanup(source.delete)
        cache = caches[settings.SESSION_CACHE_ALIAS]
        session = {"value": "فارسی"}
        source["value"] = session["value"]
        source.save()
        cache.delete(source.cache_key)

        with mock.patch.object(
            safe_session_cached_db,
            "_load_session_native",
            wraps=safe_session_cached_db._load_session_native,
        ) as read:
            self.assertEqual(
                safe_session_cached_db.SessionStore(source.session_key).load(), session
            )
            self.assertEqual(cache.get(source.cache_key), session)
            self.assertEqual(
                safe_session_cached_db.SessionStore(source.session_key).load(), session
            )
        read.assert_called_once()

    async def test_native_async_read_cache_and_expiry(self) -> None:
        source = DjangoSessionStore()
        self.addCleanup(source.delete)
        cache = caches[settings.SESSION_CACHE_ALIAS]
        await source.aset("value", "فارسی")
        await source.asave()
        key = source.session_key
        assert key is not None
        cache_key = await source.acache_key()
        await cache.adelete(cache_key)

        with (
            mock.patch.object(safe_session_cached_db, "_read_async_sessions", True),
            mock.patch.object(
                safe_session_cached_db,
                "_load_session_native",
                wraps=safe_session_cached_db._load_session_native,
            ) as read,
        ):
            self.assertEqual(
                await safe_session_cached_db.SessionStore(key).aload(), {"value": "فارسی"}
            )
            self.assertEqual(await cache.aget(cache_key), {"value": "فارسی"})
            self.assertEqual(
                await safe_session_cached_db.SessionStore(key).aload(), {"value": "فارسی"}
            )
            read.assert_called_once()

            await cache.adelete(cache_key)
            with time_machine.travel(timezone_now(), tick=False):
                await Session.objects.filter(session_key=key).aupdate(expire_date=timezone_now())
                expired = safe_session_cached_db.SessionStore(key)
                self.assertEqual(await expired.aload(), {})
                self.assertIsNone(expired.session_key)
            self.assertEqual(read.call_count, 2)
            self.assertIsNone(await cache.aget(cache_key))

    def test_native_read_resets_missing_and_expired_keys(self) -> None:
        source = DjangoSessionStore()
        self.addCleanup(source.delete)
        cache = caches[settings.SESSION_CACHE_ALIAS]
        source["value"] = "expired"
        source.save()
        key = source.session_key
        assert key is not None
        cache.delete(source.cache_key)
        with time_machine.travel(timezone_now(), tick=False):
            Session.objects.filter(session_key=key).update(expire_date=timezone_now())
            with mock.patch.object(
                safe_session_cached_db,
                "_load_session_native",
                wraps=safe_session_cached_db._load_session_native,
            ) as read:
                for session_key in (key, "f" * 32):
                    with self.subTest(session_key=session_key):
                        store = safe_session_cached_db.SessionStore(session_key)
                        self.assertEqual(store.load(), {})
                        self.assertIsNone(store.session_key)
                self.assertEqual(read.call_count, 2)

        self.assertTrue(Session.objects.filter(session_key=key).exists())
        self.assertIsNone(cache.get(source.cache_key))


@skipUnless(
    safe_session_cached_db._delete_session_native is not None,
    "Rust session database delete is disabled",
)
class TestCachedSessionDatabaseDelete(TransactionTestCase):
    async def test_native_async_delete_and_cache_invalidation(self) -> None:
        store = DjangoSessionStore()
        self.addCleanup(store.delete)
        cache = caches[settings.SESSION_CACHE_ALIAS]
        await store.aset("value", "فارسی")
        await store.asave()
        key = store.session_key
        assert key is not None
        cache_key = await store.acache_key()
        native_store = safe_session_cached_db.SessionStore()

        with (
            mock.patch.object(safe_session_cached_db, "_delete_async_sessions", True),
            mock.patch.object(
                safe_session_cached_db, "_delete_session_native", side_effect=DatabaseError
            ),
            self.assertRaises(DatabaseError),
        ):
            await native_store.adelete(key)
        self.assertTrue(await Session.objects.filter(session_key=key).aexists())
        self.assertEqual(await cache.aget(cache_key), {"value": "فارسی"})

        with (
            mock.patch.object(safe_session_cached_db, "_delete_async_sessions", True),
            mock.patch.object(
                safe_session_cached_db,
                "_delete_session_native",
                wraps=safe_session_cached_db._delete_session_native,
            ) as delete,
        ):
            await native_store.adelete()
            delete.assert_not_called()
            await native_store.adelete(key)
            self.assertFalse(await Session.objects.filter(session_key=key).aexists())
            self.assertIsNone(await cache.aget(cache_key))

            await cache.aset(cache_key, {"value": "cache only"})
            await native_store.adelete(key)
            self.assertIsNone(await cache.aget(cache_key))
            self.assertEqual(delete.call_count, 2)

    def test_native_delete_and_cache_invalidation(self) -> None:
        store = safe_session_cached_db.SessionStore()
        store["value"] = "فارسی"
        store.save()
        self.addCleanup(store.delete)
        key = store.session_key
        assert key is not None
        cache_key = store.cache_key

        with mock.patch.object(
            safe_session_cached_db,
            "_delete_session_native",
            wraps=safe_session_cached_db._delete_session_native,
        ) as delete:
            safe_session_cached_db.SessionStore().delete()
            delete.assert_not_called()
            safe_session_cached_db.SessionStore().delete(key)
            delete.assert_called_once()
            self.assertFalse(Session.objects.filter(session_key=key).exists())
            self.assertIsNone(store._cache.get(cache_key))

            store._cache.set(cache_key, {"value": "stale"})
            store.delete()
            self.assertIsNone(store._cache.get(cache_key))
            self.assertEqual(delete.call_count, 2)

    def test_native_failure_preserves_cache_and_delete_signal_uses_django(self) -> None:
        store = safe_session_cached_db.SessionStore()
        store["value"] = "existing"
        store.save()
        self.addCleanup(store.delete)
        key = store.session_key
        assert key is not None

        with (
            mock.patch.object(
                safe_session_cached_db, "_delete_session_native", side_effect=DatabaseError
            ),
            self.assertRaises(DatabaseError),
        ):
            store.delete()
        self.assertTrue(Session.objects.filter(session_key=key).exists())
        self.assertEqual(store._cache.get(store.cache_key), {"value": "existing"})

        listener = mock.Mock()
        pre_delete.connect(listener, sender=Session)
        try:
            with mock.patch.object(safe_session_cached_db, "_delete_session_native") as delete:
                store.delete()
                delete.assert_not_called()
        finally:
            pre_delete.disconnect(listener, sender=Session)
        listener.assert_called_once()
        self.assertFalse(Session.objects.filter(session_key=key).exists())
        self.assertIsNone(store._cache.get(store.cache_key))


@skipUnless(
    safe_session_cached_db._clear_expired_native is not None, "Rust session cleanup is disabled"
)
class TestCachedSessionExpiredCleanup(TransactionTestCase):
    def test_native_clearsessions_preserves_cutoff_and_cache(self) -> None:
        cache = caches[settings.SESSION_CACHE_ALIAS]
        expired, boundary, live = "e" * 32, "b" * 32, "l" * 32
        cache_key = DjangoSessionStore.cache_key_prefix + expired
        self.addCleanup(cache.delete, cache_key)
        cache.set(cache_key, {"value": "cached"})

        cutoff = timezone_now()
        Session.objects.bulk_create(
            [
                Session(session_key=expired, expire_date=cutoff - timedelta(microseconds=1)),
                Session(session_key=boundary, expire_date=cutoff),
                Session(session_key=live, expire_date=cutoff + timedelta(microseconds=1)),
            ]
        )
        with (
            self.settings(SESSION_ENGINE="zerver.lib.safe_session_cached_db"),
            time_machine.travel(cutoff, tick=False),
            mock.patch.object(
                safe_session_cached_db,
                "_clear_expired_native",
                wraps=safe_session_cached_db._clear_expired_native,
            ) as clear,
        ):
            call_command("clearsessions")
            clear.assert_called_once()
        self.assertCountEqual(
            Session.objects.values_list("session_key", flat=True), [boundary, live]
        )
        self.assertEqual(cache.get(cache_key), {"value": "cached"})

    async def test_native_async_cleanup_preserves_cutoff(self) -> None:
        expired, boundary = "e" * 32, "b" * 32
        cutoff = timezone_now()
        await Session.objects.abulk_create(
            [
                Session(session_key=expired, expire_date=cutoff - timedelta(microseconds=1)),
                Session(session_key=boundary, expire_date=cutoff),
            ]
        )
        with (
            time_machine.travel(cutoff, tick=False),
            mock.patch.object(
                safe_session_cached_db,
                "_clear_expired_native",
                wraps=safe_session_cached_db._clear_expired_native,
            ) as clear,
        ):
            await safe_session_cached_db.SessionStore.aclear_expired()
            clear.assert_called_once()
        self.assertFalse(await Session.objects.filter(session_key=expired).aexists())
        self.assertTrue(await Session.objects.filter(session_key=boundary).aexists())


class TestCachedSessionRevocationScan(TransactionTestCase):
    @skipUnless(
        session_actions._start_revocation_scan is not None,
        "Rust session revocation scan is disabled",
    )
    def test_native_all_session_revocation_reads_only_keys(self) -> None:
        cache = caches[settings.SESSION_CACHE_ALIAS]
        keys = ["e" * 32, "l" * 32]
        cache_keys = [DjangoSessionStore.cache_key_prefix + key for key in keys]
        self.addCleanup(cache.delete_many, cache_keys)
        for key in cache_keys:
            cache.set(key, {"value": "cached"})
        now = timezone_now()
        Session.objects.bulk_create(
            [
                Session(session_key=keys[0], expire_date=now - timedelta(days=1)),
                Session(session_key=keys[1], expire_date=now + timedelta(days=1)),
            ]
        )

        with (
            mock.patch.object(session_actions, "session_engine", safe_session_cached_db),
            mock.patch.object(
                session_actions,
                "_start_revocation_scan",
                wraps=session_actions._start_revocation_scan,
            ) as scan,
        ):
            delete_all_user_sessions()
            scan.assert_called_once()
            self.assertIs(scan.call_args.args[1], False)
        self.assertFalse(Session.objects.exists())
        self.assertEqual(cache.get_many(cache_keys), {})

    def make_account(
        self, subdomain: str, *, is_active: bool = True, deactivated: bool = False
    ) -> UserProfile:
        with self.settings(CORPORATE_ENABLED=False):
            realm = do_create_realm(subdomain, subdomain)
        email = f"member@{subdomain}.example.com"
        user = create_user(email, None, realm, "Member", active=is_active)
        if deactivated:
            Realm.objects.filter(id=realm.id).update(deactivated=True)
            cache_delete(user_profile_narrow_by_id_cache_key(user.id))
        self.addCleanup(cache_delete, user_profile_narrow_by_id_cache_key(user.id))
        return user

    def make_cached_session(self, user: UserProfile) -> DjangoSessionStore:
        store = DjangoSessionStore()
        store[SESSION_KEY] = str(user.id)
        store.save()
        self.addCleanup(store.delete)
        return store

    def test_native_realm_session_revocation_includes_inactive_accounts(self) -> None:
        read_members = session_actions._read_revocation_realm_members
        if read_members is None:
            self.skipTest("Rust organization membership lookup is disabled")

        inactive = self.make_account("inactive-member", is_active=False)
        outside = self.make_account("outside-member")
        removed = [self.make_cached_session(inactive), self.make_cached_session(inactive)]
        preserved = self.make_cached_session(outside)

        with (
            mock.patch.object(session_actions, "session_engine", safe_session_cached_db),
            mock.patch.object(
                session_actions, "_read_revocation_realm_members", wraps=read_members
            ) as read,
        ):
            delete_realm_user_sessions(inactive.realm)
            read.assert_called_once()
            self.assertEqual(read.call_args.args[1], inactive.realm_id)

        cache = caches[settings.SESSION_CACHE_ALIAS]
        for store in removed:
            self.assertFalse(Session.objects.filter(session_key=store.session_key).exists())
            self.assertIsNone(cache.get(store.cache_key))
        self.assertTrue(Session.objects.filter(session_key=preserved.session_key).exists())
        self.assertIsNotNone(cache.get(preserved.cache_key))

    def test_deactivated_session_cleanup_preserves_active_organization(self) -> None:
        active = self.make_account("active-organization")
        deactivated = self.make_account("deactivated-organization", deactivated=True)
        active_session = self.make_cached_session(active)
        deactivated_session = self.make_cached_session(deactivated)

        with mock.patch.object(session_actions, "session_engine", safe_session_cached_db):
            delete_all_deactivated_user_sessions()

        self.assertTrue(Session.objects.filter(session_key=active_session.session_key).exists())
        self.assertFalse(
            Session.objects.filter(session_key=deactivated_session.session_key).exists()
        )
        cache = caches[settings.SESSION_CACHE_ALIAS]
        self.assertIsNotNone(cache.get(active_session.cache_key))
        self.assertIsNone(cache.get(deactivated_session.cache_key))


class TestSessions(ZulipTestCase):
    def do_test_session(
        self, user: UserProfile, action: Callable[[], Any], realm: Realm, expected_result: bool
    ) -> None:
        self.login_user(user)
        self.assertIn("_auth_user_id", self.client.session)
        action()
        if expected_result:
            result = self.client_get("/", subdomain=realm.subdomain)
            self.assertEqual(200, result.status_code)
            self.assertTrue('is_spectator":true' in str(result.content))
        else:
            self.assertIn("_auth_user_id", self.client.session)

    def test_delete_session(self) -> None:
        user_profile = self.example_user("hamlet")
        self.login_user(user_profile)
        self.assertIn("_auth_user_id", self.client.session)
        for session in user_sessions(user_profile):
            delete_session(session)
        result = self.client_get("/")
        self.assertEqual(result.status_code, 200)
        self.assertTrue('is_spectator":true' in str(result.content))

    def test_delete_user_sessions(self) -> None:
        user_profile = self.example_user("hamlet")
        self.do_test_session(
            user_profile, lambda: delete_user_sessions(user_profile), get_realm("zulip"), True
        )
        self.do_test_session(
            self.example_user("othello"),
            lambda: delete_user_sessions(user_profile),
            get_realm("zulip"),
            False,
        )

    def test_delete_realm_user_sessions(self) -> None:
        realm = get_realm("zulip")
        self.do_test_session(
            self.example_user("hamlet"),
            lambda: delete_realm_user_sessions(realm),
            get_realm("zulip"),
            True,
        )
        self.do_test_session(
            self.mit_user("sipbtest"),
            lambda: delete_realm_user_sessions(realm),
            get_realm("zephyr"),
            False,
        )

    def test_delete_all_user_sessions(self) -> None:
        self.do_test_session(
            self.example_user("hamlet"),
            delete_all_user_sessions,
            get_realm("zulip"),
            True,
        )

        lear_realm = get_realm("lear")
        do_set_realm_property(lear_realm, "enable_spectator_access", True, acting_user=None)
        self.make_stream(
            "web_public_stream",
            realm=lear_realm,
            is_web_public=True,
        )
        self.do_test_session(
            self.lear_user("cordelia"),
            delete_all_user_sessions,
            lear_realm,
            True,
        )

    def test_delete_all_deactivated_user_sessions(self) -> None:
        # Test that no exception is thrown with a logged-out session
        self.login("othello")
        self.assertIn("_auth_user_id", self.client.session)
        self.client_post("/accounts/logout/")
        delete_all_deactivated_user_sessions()
        result = self.client_get("/")
        self.assertEqual(result.status_code, 200)
        self.assertTrue('is_spectator":true' in str(result.content))

        # Test nothing happens to an active user's session
        self.login("othello")
        self.assertIn("_auth_user_id", self.client.session)
        delete_all_deactivated_user_sessions()
        self.assertIn("_auth_user_id", self.client.session)

        # Test that a deactivated session gets logged out
        user_profile_3 = self.example_user("cordelia")
        self.login_user(user_profile_3)
        self.assertIn("_auth_user_id", self.client.session)
        change_user_is_active(user_profile_3, False)
        with self.assertLogs(level="INFO") as info_logs:
            delete_all_deactivated_user_sessions()
        self.assertEqual(
            info_logs.output,
            [f"INFO:root:Deactivating session for deactivated user {user_profile_3.id}"],
        )
        result = self.client_get("/")
        self.assertEqual(result.status_code, 200)
        self.assertTrue('is_spectator":true' in str(result.content))


class TestExpirableSessionVars(ZulipTestCase):
    @override
    def setUp(self) -> None:
        self.session = self.client.session
        super().setUp()

    def test_set_and_get_basic(self) -> None:
        start_time = timezone_now()
        with time_machine.travel(start_time, tick=False):
            set_expirable_session_var(
                self.session, "test_set_and_get_basic", "some_value", expiry_seconds=10
            )
            value = get_expirable_session_var(self.session, "test_set_and_get_basic")
            self.assertEqual(value, "some_value")
        with time_machine.travel((start_time + timedelta(seconds=11)), tick=False):
            value = get_expirable_session_var(self.session, "test_set_and_get_basic")
            self.assertEqual(value, None)

    def test_set_and_get_with_delete(self) -> None:
        set_expirable_session_var(
            self.session, "test_set_and_get_with_delete", "some_value", expiry_seconds=10
        )
        value = get_expirable_session_var(self.session, "test_set_and_get_with_delete", delete=True)
        self.assertEqual(value, "some_value")
        self.assertEqual(
            get_expirable_session_var(self.session, "test_set_and_get_with_delete"), None
        )

    def test_get_var_not_set(self) -> None:
        value = get_expirable_session_var(
            self.session, "test_get_var_not_set", default_value="default"
        )
        self.assertEqual(value, "default")

    def test_get_var_is_not_expirable(self) -> None:
        self.session["test_get_var_is_not_expirable"] = 0
        with self.assertLogs(level="WARNING") as m:
            value = get_expirable_session_var(
                self.session, "test_get_var_is_not_expirable", default_value="default"
            )
            self.assertEqual(value, "default")
            self.assertIn(
                "WARNING:root:get_expirable_session_var: error getting test_get_var_is_not_expirable",
                m.output[0],
            )

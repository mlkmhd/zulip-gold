import os
from base64 import b64encode
from contextlib import ExitStack
from importlib import import_module
from pathlib import Path
from tempfile import TemporaryDirectory
from types import ModuleType, SimpleNamespace
from unittest import SkipTest, skipUnless
from unittest.mock import Mock, patch
from urllib.parse import quote, urlencode, urlsplit

import orjson
import pika
from django.conf import settings
from django.contrib.sessions.backends.db import SessionStore
from django.db import connection
from django.db.models.signals import post_save
from django.test import LiveServerTestCase
from django.test.utils import CaptureQueriesContext
from typing_extensions import override

from zerver.actions.direct_message_groups import do_set_direct_message_group_pin
from zerver.lib import native_dm_pin
from zerver.lib.test_classes import ZulipTestCase, ZulipTransactionTestCase
from zerver.lib.test_rust_http import request_test_http, rust_http_service
from zerver.models import Subscription
from zerver.models.recipients import get_direct_message_group, get_or_create_direct_message_group


def extension() -> ModuleType:
    try:
        module = import_module("_zulip_backend")
    except ModuleNotFoundError:
        raise SkipTest("Rust extension is not installed") from None
    if not callable(getattr(module, "set_existing_dm_pin", None)):
        raise SkipTest("Rust extension does not support existing direct-message pins")
    return module


class DirectMessagePinRustTest(ZulipTestCase):
    @override
    def setUp(self) -> None:
        super().setUp()
        self.owner = self.example_user("hamlet")
        self.peer = self.example_user("cordelia")
        group = get_or_create_direct_message_group(sorted((self.owner.id, self.peer.id)))
        recipient_id = group.recipient_id
        assert recipient_id is not None
        self.row = Subscription.objects.get(user_profile=self.owner, recipient_id=recipient_id)
        self.peer_row = Subscription.objects.get(user_profile=self.peer, recipient_id=recipient_id)

    def test_basic_and_session_preserve_the_owner_and_event(self) -> None:
        backend = extension()
        witness = Mock(wraps=backend.set_existing_dm_pin)
        self.login_user(self.owner)
        form = {
            "user_ids": orjson.dumps([self.peer.id, self.owner.id, self.peer.id]).decode(),
            "pinned": "true",
        }

        def run(mode: SimpleNamespace | None, session: bool) -> tuple[int, bytes]:
            Subscription.objects.filter(id=self.row.id).update(pin_to_top=False)
            with (
                patch.object(native_dm_pin, "_backend", mode),
                self.capture_send_event_calls(expected_num_events=1) as events,
            ):
                response = (
                    self.client_post("/json/users/me/dm_conversations/pin", form)
                    if session
                    else self.api_post(self.owner, "/api/v1/users/me/dm_conversations/pin", form)
                )
            self.assert_json_success(response)
            self.assertEqual(
                events,
                [
                    {
                        "event": {
                            "type": "direct_message_conversation",
                            "user_ids": [self.peer.id],
                            "pinned": True,
                        },
                        "users": [self.owner.id],
                    }
                ],
            )
            self.row.refresh_from_db()
            self.peer_row.refresh_from_db()
            self.assertTrue(self.row.pin_to_top)
            self.assertFalse(self.peer_row.pin_to_top)
            return response.status_code, response.content

        for session in (False, True):
            legacy = run(None, session)
            self.assertEqual(run(SimpleNamespace(set_existing_dm_pin=witness), session), legacy)
            self.assertEqual(run(SimpleNamespace(), session), legacy)
        self.assertEqual(witness.call_count, 2)
        for call in witness.call_args_list:
            self.assertEqual(call.args[1], self.owner.id)
            self.assertEqual(set(call.args[2]), {self.owner.id, self.peer.id})
            self.assertIs(call.args[3], True)

    def test_one_statement_and_legacy_model_hooks(self) -> None:
        backend = extension()
        witness = Mock(wraps=backend.set_existing_dm_pin)
        native = SimpleNamespace(set_existing_dm_pin=witness)

        def measure(candidate: SimpleNamespace | None, change: bool) -> int:
            Subscription.objects.filter(id=self.row.id).update(pin_to_top=False)
            with (
                patch.object(native_dm_pin, "_backend", candidate),
                CaptureQueriesContext(connection) as queries,
                self.capture_send_event_calls(expected_num_events=int(change)),
            ):
                do_set_direct_message_group_pin(self.owner, [self.peer.id], pinned=change)
            self.row.refresh_from_db()
            self.assertEqual(self.row.pin_to_top, change)
            return sum(
                any(
                    name in query["sql"]
                    for name in ("zerver_subscription", "zerver_huddle", "zerver_recipient")
                )
                for query in queries
            )

        self.assertEqual(measure(None, True), 4)
        self.assertEqual(measure(None, False), 3)
        self.assertEqual(measure(native, True), 1)
        self.assertEqual(measure(native, False), 1)
        self.assertEqual(witness.call_count, 2)

        hook = Mock()
        post_save.connect(hook, sender=Subscription, weak=False)
        try:
            self.assertEqual(measure(native, True), 4)
        finally:
            post_save.disconnect(hook, sender=Subscription)
        hook.assert_called_once()
        self.assertEqual(witness.call_count, 2)

    def test_native_write_rolls_back_without_replaying(self) -> None:
        backend = extension()
        witness = Mock(wraps=backend.set_existing_dm_pin)
        with (
            patch.object(native_dm_pin, "_backend", SimpleNamespace(set_existing_dm_pin=witness)),
            patch(
                "zerver.actions.direct_message_groups.send_event_on_commit",
                side_effect=RuntimeError("synthetic abort after native pin"),
            ),
            self.capture_send_event_calls(expected_num_events=0),
            self.assertRaisesMessage(RuntimeError, "synthetic abort after native pin"),
            self.artificial_transaction_savepoint(),
        ):
            do_set_direct_message_group_pin(self.owner, [self.peer.id], pinned=True)
        self.row.refresh_from_db()
        self.assertFalse(self.row.pin_to_top)
        witness.assert_called_once()


@skipUnless(
    os.environ.get("ZULIP_RUST_HTTP_BIN") and os.environ.get("ZULIP_RUST_ACTIVITY_TEST_VHOST"),
    "Rust HTTP binary and private RabbitMQ vhost are required",
)
class DirectMessagePinHTTPTest(ZulipTransactionTestCase, LiveServerTestCase):
    def test_api_and_session_pin_parity(self) -> None:
        with ExitStack() as cleanup:
            self.exercise_pin_routes(cleanup)

    def exercise_pin_routes(self, cleanup: ExitStack) -> None:
        vhost = os.environ["ZULIP_RUST_ACTIVITY_TEST_VHOST"]
        assert vhost.startswith("zulip-rust-test-")
        password = settings.RABBITMQ_PASSWORD
        assert password is not None
        amqp_url = (
            f"amqp://{quote(settings.RABBITMQ_USERNAME, safe='')}:{quote(password, safe='')}"
            f"@{settings.RABBITMQ_HOST}:{settings.RABBITMQ_PORT}/{quote(vhost, safe='')}"
        )
        owner = self.example_user("hamlet")
        peer = self.example_user("cordelia")
        members = sorted([owner.id, peer.id])
        group = get_direct_message_group(members)
        if group is None:
            group = get_or_create_direct_message_group(members)
            assert group.recipient is not None
            cleanup.callback(group.recipient.delete)
            cleanup.callback(group.delete)
        assert group.recipient_id is not None
        rows = Subscription.objects.filter(recipient_id=group.recipient_id)
        own = rows.get(user_profile=owner)
        other = rows.get(user_profile=peer)
        cleanup.callback(rows.filter(id=own.id).update, pin_to_top=own.pin_to_top)

        session = SessionStore()
        session.update(
            {
                "_auth_user_id": str(owner.id),
                "_auth_user_backend": "zproject.backends.DevAuthBackend",
                "_auth_user_hash": owner.get_session_auth_hash(),
            }
        )
        session.create()
        cleanup.callback(session.delete)
        token = "a" * 32
        basic = b64encode(f"{owner.delivery_email}:{owner.api_key}".encode()).decode()
        auth = (
            {"Authorization": f"Basic {basic}"},
            {
                "Cookie": f"{settings.SESSION_COOKIE_NAME}={session.session_key}; {settings.CSRF_COOKIE_NAME}={token}",
                "X-CSRFToken": token,
                "Origin": f"https://{owner.realm.host}",
                "X-Forwarded-Proto": "https",
            },
        )
        paths = ("/api/v1/users/me/dm_conversations/pin", "/json/users/me/dm_conversations/pin")
        django_port = urlsplit(self.live_server_url).port
        assert django_port is not None
        with (
            self.settings(
                USING_RABBITMQ=True,
                RABBITMQ_VHOST=vhost,
                TORNADO_PROCESSES=1,
                SECURE_PROXY_SSL_HEADER=("HTTP_X_FORWARDED_PROTO", "https"),
            ),
            pika.BlockingConnection(pika.URLParameters(amqp_url)) as broker,
            TemporaryDirectory() as directory,
        ):
            channel = broker.channel()
            for queue in ("notify_tornado", "user_activity"):
                channel.queue_declare(queue, durable=True)
                channel.queue_purge(queue)

            def exercise(port: int, path: str, headers: dict[str, str]) -> list[tuple[int, object]]:
                rows.filter(id=own.id).update(pin_to_top=False)
                results = []
                cases: tuple[tuple[dict[str, str], int, bool, bool], ...] = (
                    ({}, 400, False, False),
                    ({"user_ids": "[true]", "pinned": "true"}, 400, False, False),
                    ({"user_ids": "[9223372036854775808]", "pinned": "true"}, 400, False, False),
                    (
                        {
                            "user_ids": f"[{peer.id},{owner.id},{peer.id}]",
                            "pinned": "true",
                            "extra": "1",
                        },
                        200,
                        True,
                        True,
                    ),
                    ({"user_ids": f"[{peer.id}]", "pinned": "true"}, 200, True, False),
                    ({"user_ids": f"[{peer.id}]", "pinned": "false"}, 200, False, True),
                )
                for form, status, pinned, changed in cases:
                    result = request_test_http(
                        port,
                        "POST",
                        owner.realm.host,
                        {**headers, "Content-Type": "application/x-www-form-urlencoded"},
                        path,
                        body=urlencode(form),
                    )
                    self.assertEqual(result[0], status, result[1])
                    self.assertEqual(rows.get(id=own.id).pin_to_top, pinned)
                    self.assertEqual(rows.get(id=other.id).pin_to_top, other.pin_to_top)
                    payload = channel.basic_get("notify_tornado", auto_ack=True)[2]
                    if changed:
                        assert payload is not None
                        self.assertEqual(
                            orjson.loads(payload),
                            {
                                "event": {
                                    "type": "direct_message_conversation",
                                    "user_ids": [peer.id],
                                    "pinned": pinned,
                                },
                                "users": [owner.id],
                            },
                        )
                    else:
                        self.assertIsNone(payload)
                    self.assertIsNone(channel.basic_get("notify_tornado", auto_ack=True)[2])
                    results.append((result[0], orjson.loads(result[1])))
                return results

            secret = Path(directory) / "secret"
            secret.write_text(settings.SECRET_KEY)
            secret.chmod(0o600)
            routes = list(zip(paths, auth, strict=True))
            with patch.object(native_dm_pin, "_backend", None):
                baseline = [exercise(django_port, path, headers) for path, headers in routes]
            with rust_http_service(
                {
                    "ZULIP_RUST_DM_PIN_WRITES": "1",
                    "ZULIP_RUST_AMQP_URL": amqp_url,
                    "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(secret),
                    "ZULIP_RUST_SESSION_COOKIE_NAME": settings.SESSION_COOKIE_NAME,
                    "ZULIP_RUST_CSRF_COOKIE_NAME": settings.CSRF_COOKIE_NAME,
                    "ZULIP_RUST_DJANGO_AUTH_BACKENDS": orjson.dumps(
                        settings.AUTHENTICATION_BACKENDS
                    ).decode(),
                    "ZULIP_RUST_WEB_POST_SCHEME": "https",
                }
            ) as rust_port:
                for (path, headers), expected in zip(routes, baseline, strict=True):
                    with self.subTest(path=path):
                        self.assertEqual(exercise(rust_port, path, headers), expected)
            with patch.object(native_dm_pin, "_backend", None):
                self.assertEqual(
                    [exercise(django_port, path, headers) for path, headers in routes], baseline
                )

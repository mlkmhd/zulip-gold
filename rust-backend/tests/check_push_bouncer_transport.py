# ruff: noqa: INP001
"""Verify push bouncer delivery against a private HTTPS endpoint through CONNECT."""

import argparse
import gzip
import os
import ssl
import subprocess
import sys
import tempfile
from base64 import b64encode
from collections.abc import Iterator
from contextlib import contextmanager
from http.client import parse_headers
from pathlib import Path
from socketserver import StreamRequestHandler, ThreadingTCPServer
from statistics import median
from threading import Thread
from time import perf_counter
from typing import TYPE_CHECKING, Any
from unittest.mock import patch
from urllib.parse import parse_qs, unquote, urlsplit
from uuid import uuid4

import django
import orjson
import pika
import requests.adapters
from check_user_activity_worker import worker_process
from django.test.utils import override_settings
from django.urls import resolve
from read_proxy_fixture import (
    validate_fixture,
    validate_local_root,
    verify_private_database,
    wait_until,
)
from typing_extensions import override

if TYPE_CHECKING:
    from zerver.models import PushDeviceToken, UserMessage

HOST = "push-bouncer.example.test"
AUTHORIZATION = "Basic " + b64encode(b"fixture-installation:fixture-secret").decode("ascii")
BILLING_PATH = "/api/v1/remotes/server/billing"
BILLING_URL = f"https://{HOST}/remote-billing-login/fixture/"


class FixtureProxy(ThreadingTCPServer):
    requests: list[tuple[str, bytes]]

    def __init__(self, tls: ssl.SSLContext) -> None:
        self.tls = tls
        self.requests = []
        self.startup_requests: list[str] = []
        self.billing_requests: list[bytes] = []
        self.billing_registered = False
        self.reject_removal = False
        super().__init__(("127.0.0.1", 0), FixtureHandler)


class FixtureHandler(StreamRequestHandler):
    server: FixtureProxy

    @override
    def handle(self) -> None:
        command = self.rfile.readline().decode("ascii").split()
        assert command[:2] == ["CONNECT", f"{HOST}:443"]
        headers = parse_headers(self.rfile)
        assert headers["X-Smokescreen-Role"] == "push_bouncer"
        assert headers["Authorization"] is None
        self.wfile.write(b"HTTP/1.1 200 Connection established\r\n\r\n")
        try:
            conn = self.server.tls.wrap_socket(self.connection, server_side=True)
        except ssl.SSLError:
            # The untrusted connection should terminate during the TLS handshake.
            return
        with conn, conn.makefile("rb") as source:
            method, path, _ = source.readline().decode("ascii").split()
            headers = parse_headers(source)
            assert headers["Authorization"] == AUTHORIZATION
            assert headers["X-Smokescreen-Role"] is None
            body = source.read(int(headers.get("Content-Length", "0")))
            reply: dict[str, Any]
            if path == "/api/v1/remotes/server/analytics/status":
                assert method == "GET"
                self.server.startup_requests.append(path)
                status = "200 OK"
                reply = {
                    "last_realm_count_id": 2**31,
                    "last_installation_count_id": 2**31,
                    "last_realmauditlog_id": 2**31,
                }
            elif path == "/api/v1/remotes/server/analytics":
                assert method == "POST"
                assert headers["Content-Type"] == "application/x-www-form-urlencoded"
                self.server.startup_requests.append(path)
                status, reply = "200 OK", {"realms": {}}
                self.server.billing_registered = True
            elif path == BILLING_PATH:
                assert method == "POST"
                assert headers["Content-Type"] == "application/x-www-form-urlencoded"
                self.server.billing_requests.append(body)
                if self.server.billing_registered:
                    status, reply = (
                        "200 OK",
                        {"result": "success", "billing_access_url": BILLING_URL},
                    )
                else:
                    status, reply = (
                        "400 Bad Request",
                        {
                            "code": "MISSING_REMOTE_REALM",
                            "msg": "Fixture realm is missing",
                        },
                    )
            else:
                assert method == "POST"
                assert headers["Content-Type"] == "application/json"
                self.server.requests.append((path, body))
                request = orjson.loads(body)
                status, reply = self.push_response(request)
            response = gzip.compress(orjson.dumps(reply))
            conn.sendall(
                f"HTTP/1.1 {status}\r\n"
                "Content-Type: application/json\r\n"
                "Content-Encoding: gzip\r\n"
                f"Content-Length: {len(response)}\r\n"
                "Connection: close\r\n\r\n".encode("ascii")
            )
            conn.sendall(response)

    def push_response(self, request: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        if "mode" in request:
            return {
                "success": ("200 OK", {"result": "success", "echo": request["content"]}),
                "unavailable": ("503 Service Unavailable", {}),
                "unknown-realm": (
                    "400 Bad Request",
                    {"code": "MISSING_REMOTE_REALM", "msg": "Fixture realm is missing"},
                ),
            }[request["mode"]]
        if self.server.reject_removal and request["gcm_payload"].get("event") == "remove":
            self.server.reject_removal = False
            return "503 Service Unavailable", {}
        return "200 OK", {
            "total_android_devices": 1,
            "total_apple_devices": 0,
            "deleted_devices": {
                "android_devices": request["android_devices"],
                "apple_devices": [],
            },
        }


@contextmanager
def proxy(cert: Path, key: Path) -> Iterator[FixtureProxy]:
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    with FixtureProxy(tls) as server:
        thread = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.1})
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def create_certificate(root: Path) -> tuple[Path, Path]:
    key, cert = root / "push-bouncer.key", root / "push-bouncer.crt"
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-nodes",
            "-newkey",
            "rsa:2048",
            "-days",
            "1",
            "-keyout",
            key,
            "-out",
            cert,
            "-subj",
            f"/CN={HOST}",
            "-addext",
            f"subjectAltName=DNS:{HOST}",
        ],
        check=True,
        capture_output=True,
    )
    return cert, key


def create_notification_case() -> tuple["UserMessage", "PushDeviceToken"]:
    from zerver.actions.message_send import check_message, do_send_messages
    from zerver.lib.addressee import Addressee
    from zerver.lib.create_user import create_user
    from zerver.models import PushDeviceToken, UserMessage, UserProfile
    from zerver.models.clients import get_client

    sender = UserProfile.objects.get(realm__string_id="zulip", delivery_email="hamlet@zulip.com")
    identifier = uuid4().hex[:12]
    recipient = create_user(
        f"push-transport-{identifier}@zulip.com", None, sender.realm, "Push transport fixture"
    )
    recipient.enable_offline_push_notifications = True
    recipient.save(update_fields=["enable_offline_push_notifications"])
    device = PushDeviceToken.objects.create(
        user=recipient, kind=PushDeviceToken.FCM, token=f"fixture-{identifier}"
    )
    message = check_message(
        sender,
        get_client("website"),
        Addressee.for_user_profile(recipient),
        "اعلان آزمایشی کارگر",
        no_previews=True,
        disable_external_notifications=True,
    )
    [result] = do_send_messages([message])
    receipt = UserMessage.objects.get(user_profile=recipient, message_id=result.message_id)
    return receipt, device


def check_worker(server: FixtureProxy) -> None:
    from django.db.models import Sum

    from analytics.models import RealmCount
    from zerver.models import PushDeviceToken
    from zerver.models.scheduled_jobs import NotificationTriggers
    from zerver.worker.missedmessage_mobile_notifications import PushNotificationsWorker

    receipt, device = create_notification_case()
    counters = RealmCount.objects.filter(
        realm=receipt.user_profile.realm, property="mobile_pushes_sent::day"
    )
    before = counters.aggregate(total=Sum("value", default=0))["total"]
    event = {
        "user_profile_id": receipt.user_profile_id,
        "message_id": receipt.message_id,
        "trigger": NotificationTriggers.DIRECT_MESSAGE,
    }

    worker = PushNotificationsWorker()
    request_count = len(server.requests)
    worker.consume_single_event(event)
    receipt.refresh_from_db()
    assert receipt.flags.active_mobile_push_notification
    assert not PushDeviceToken.objects.filter(id=device.id).exists()
    assert counters.aggregate(total=Sum("value", default=0))["total"] == before + 1
    assert len(server.requests) == request_count + 1
    path, body = server.requests[-1]
    assert path == "/api/v1/remotes/push/notify"
    assert orjson.loads(body)["android_devices"] == [device.token]
    worker.consume_single_event(event)
    assert len(server.requests) == request_count + 1


def replay_billing(server: FixtureProxy) -> list[bytes]:
    from django.test import Client

    from zerver.lib.types import AnalyticsDataUploadLevel
    from zerver.models import UserProfile

    owner = UserProfile.objects.filter(
        realm__string_id="zulip", is_active=True, role=UserProfile.ROLE_REALM_OWNER
    ).first()
    assert owner is not None and owner.has_billing_access
    server.billing_registered = False
    startup = len(server.startup_requests)
    sent = len(server.billing_requests)
    client = Client()
    with override_settings(SEND_LOGIN_EMAILS=False):
        client.force_login(owner, backend="zproject.backends.EmailAuthBackend")
    session = client.session
    try:
        with override_settings(ANALYTICS_DATA_UPLOAD_LEVEL=AnalyticsDataUploadLevel.BILLING):
            redirect = client.get(
                "/self-hosted-billing/", {"next_page": "plans"}, headers={"Host": owner.realm.host}
            )
            assert redirect.status_code == 302 and redirect["Location"] == BILLING_URL
            response = client.get(
                "/json/self-hosted-billing",
                {"next_page": "plans"},
                headers={"Host": owner.realm.host},
            )
            assert (
                response.status_code == 200 and response.json()["billing_access_url"] == BILLING_URL
            )
    finally:
        session.delete(session.session_key)

    assert server.startup_requests[startup:] == [
        "/api/v1/remotes/server/analytics/status",
        "/api/v1/remotes/server/analytics",
    ]
    calls = server.billing_requests[sent:]
    assert len(calls) == 3 and calls[0] == calls[1] == calls[2]
    form = parse_qs(calls[0].decode("ascii"))
    assert form["next_page"] == ["plans"]
    assert orjson.loads(form["user"][0])["uuid"] == str(owner.uuid)
    assert orjson.loads(form["realm"][0])["uuid"] == str(owner.realm.uuid)
    return calls


def check_transport(server: FixtureProxy, cert: Path) -> None:
    from zerver.lib import native_outbound_http
    from zerver.lib.exceptions import MissingRemoteRealmError
    from zerver.lib.remote_server import (
        PushNotificationBouncerRetryLaterError,
        PushNotificationBouncerServerError,
        send_json_to_push_bouncer,
    )

    extension = native_outbound_http._post_push_bouncer
    assert extension is not None
    # URL modules configure logging on import. Load them before the proxy test
    # overrides DEVELOPMENT to enable the Smokescreen adapter.
    resolve("/self-hosted-billing/")
    native_paths: list[str] = []

    def trace(url: str, *args: Any) -> Any:
        native_paths.append(url)
        return extension(url, *args)

    def check_results() -> None:
        try:
            send_json_to_push_bouncer("POST", "push/notify", {"mode": "unavailable", "content": ""})
        except PushNotificationBouncerServerError as error:
            assert error.msg == "Received 503 from push notification bouncer"
        else:
            raise AssertionError("503 should be retried by the worker")
        try:
            send_json_to_push_bouncer(
                "POST", "push/e2ee/notify", {"mode": "unknown-realm", "content": ""}
            )
        except MissingRemoteRealmError:
            pass
        else:
            raise AssertionError("400 should propagate the missing realm response")
        for endpoint in ("push/notify", "push/e2ee/notify"):
            assert send_json_to_push_bouncer(
                "POST", endpoint, {"mode": "success", "content": "اعلان آزمایشی"}
            ) == {"result": "success", "echo": "اعلان آزمایشی"}

    network_env = dict.fromkeys(
        (
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "no_proxy",
            "CURL_CA_BUNDLE",
            "REQUESTS_CA_BUNDLE",
        ),
        "",
    )
    with (
        override_settings(
            DEVELOPMENT=False,
            ZULIP_SERVICES_URL=f"https://{HOST}",
            ZULIP_SERVICE_PUSH_NOTIFICATIONS=True,
            ZULIP_ORG_ID="fixture-installation",
            ZULIP_ORG_KEY="fixture-secret",
        ),
        patch(
            "zerver.lib.outgoing_http.get_config",
            side_effect=lambda section, option, default: {
                "host": "127.0.0.1",
                "port": str(server.server_address[1]),
            }[option],
        ),
        patch.dict(os.environ, network_env),
    ):
        with (
            patch.object(native_outbound_http, "_post_push_bouncer", None),
            patch.dict(os.environ, {"REQUESTS_CA_BUNDLE": str(cert)}),
        ):
            check_results()
            expected_billing = replay_billing(server)
        expected = list(server.requests)
        with patch.object(native_outbound_http, "_post_push_bouncer", trace):
            try:
                send_json_to_push_bouncer("POST", "push/notify", {"mode": "success", "content": ""})
            except PushNotificationBouncerRetryLaterError:
                assert server.requests == expected
            else:
                raise AssertionError("Untrusted push bouncer certificate was accepted")
            with patch.object(native_outbound_http, "DEFAULT_CA_BUNDLE_PATH", str(cert)):
                check_results()
                assert server.requests == expected * 2
                assert len(native_paths) == 5
                check_worker(server)
                assert len(native_paths) == 6
                # The analytics refresh uses Requests while the billing POST uses Rust.
                with (
                    patch.object(requests.adapters, "DEFAULT_CA_BUNDLE_PATH", str(cert)),
                    patch.object(
                        requests.adapters,
                        "_preloaded_ssl_context",
                        ssl.create_default_context(cafile=str(cert)),
                        create=True,
                    ),
                ):
                    assert replay_billing(server) == expected_billing
                assert native_paths[6:] == [f"https://{HOST}{BILLING_PATH}"] * 3

        payload = {"mode": "success", "content": "پیام"}
        times: dict[str, list[float]] = {"Requests": [], "Rust": []}
        for mode, samples in times.items():
            native = mode == "Rust"
            with (
                patch.object(
                    native_outbound_http, "_post_push_bouncer", extension if native else None
                ),
                patch.object(native_outbound_http, "DEFAULT_CA_BUNDLE_PATH", str(cert)),
                patch.dict(os.environ, {"REQUESTS_CA_BUNDLE": "" if native else str(cert)}),
            ):
                for _ in range(20):
                    start = perf_counter()
                    assert send_json_to_push_bouncer("POST", "push/notify", payload) == {
                        "result": "success",
                        "echo": "پیام",
                    }
                    samples.append(perf_counter() - start)
        print(
            ", ".join(f"{mode} median {median(data) * 1000:.2f} ms" for mode, data in times.items())
        )


def check_queue(root: Path, work: Path, cert: Path, server: FixtureProxy, binary: Path) -> None:
    from django.db.models import Sum

    from analytics.models import RealmCount
    from zerver.lib.queue import mobile_notifications_queue_name
    from zerver.models import PushDeviceToken

    url = os.environ["ZULIP_RUST_AMQP_URL"]
    address = urlsplit(url)
    vhost = unquote(address.path.removeprefix("/"))
    assert address.scheme == "amqp" and address.hostname == "127.0.0.1" and vhost not in ("", "/")
    worker_settings = work / "mobile_worker_settings.py"
    native_trace = work / "push-posts"
    ack_trace = work / "push-acks"
    base_queue = "missedmessage_mobile_notifications"
    env = {key: value for key, value in os.environ.items() if not key.lower().endswith("_proxy")}
    env.update(
        DJANGO_SETTINGS_MODULE=worker_settings.stem,
        PYTHONPATH=f"{work}:{os.environ['PYTHONPATH']}",
        REQUESTS_CA_BUNDLE="",
        CURL_CA_BUNDLE="",
    )
    with pika.BlockingConnection(pika.URLParameters(url)) as broker:
        channel = broker.channel()
        channel.confirm_delivery()
        for shards, use_rust in [(1, True), (3, True), (3, False)]:
            receipt, device = create_notification_case()
            receipt.flags.active_mobile_push_notification = True
            receipt.save(update_fields=["flags"])
            counters = RealmCount.objects.filter(
                realm=receipt.user_profile.realm, property="mobile_pushes_sent::day"
            )
            before = counters.aggregate(total=Sum("value", default=0))["total"]
            with override_settings(MOBILE_NOTIFICATIONS_SHARDS=shards):
                queue = mobile_notifications_queue_name(receipt.user_profile_id)
            info = channel.queue_declare(queue, durable=True).method
            assert info.message_count == info.consumer_count == 0
            native_trace.unlink(missing_ok=True)
            ack_trace.unlink(missing_ok=True)
            worker_settings.write_text(
                "import ssl\n"
                "from importlib import import_module\n"
                "from pathlib import Path\n"
                "import requests.adapters\n"
                "from pika.adapters.blocking_connection import BlockingChannel\n"
                "from zerver.lib.types import AnalyticsDataUploadLevel\n"
                "from zproject.config import config_file\n"
                f"globals().update({{key: value for key, value in vars(import_module({os.environ['DJANGO_SETTINGS_MODULE']!r})).items() if key.isupper()}})\n"
                "USING_RABBITMQ = True\nDEVELOPMENT = STAGING = False\n"
                "RABBITMQ_HOST = '127.0.0.1'\nRABBITMQ_USE_TLS = False\n"
                f"RABBITMQ_PORT = {address.port or 5672}\nRABBITMQ_VHOST = {vhost!r}\n"
                f"MOBILE_NOTIFICATIONS_SHARDS = {shards}\n"
                f"ZULIP_SERVICES_URL = 'https://{HOST}'\n"
                "ZULIP_SERVICE_PUSH_NOTIFICATIONS = True\n"
                "ZULIP_ORG_ID = 'fixture-installation'\nZULIP_ORG_KEY = 'fixture-secret'\n"
                "ANALYTICS_DATA_UPLOAD_LEVEL = AnalyticsDataUploadLevel.BILLING\n"
                "if not config_file.has_section('http_proxy'):\n"
                "    config_file.add_section('http_proxy')\n"
                "config_file.set('http_proxy', 'host', '127.0.0.1')\n"
                f"config_file.set('http_proxy', 'port', {str(server.server_address[1])!r})\n"
                f"requests.adapters.DEFAULT_CA_BUNDLE_PATH = {str(cert)!r}\n"
                "if hasattr(requests.adapters, '_preloaded_ssl_context'):\n"
                f"    requests.adapters._preloaded_ssl_context = ssl.create_default_context(cafile={str(cert)!r})\n"
                "from zerver.lib import native_outbound_http\n"
                f"native_outbound_http.DEFAULT_CA_BUNDLE_PATH = {str(cert)!r}\n"
                "post = native_outbound_http._post_push_bouncer\n"
                "assert post is not None\n"
                "def traced(*args):\n"
                f"    with Path({str(native_trace)!r}).open('a') as marker:\n"
                "        marker.write('send\\n')\n"
                "    return post(*args)\n"
                "native_outbound_http._post_push_bouncer = traced\n"
                "ack = BlockingChannel.basic_ack\n"
                "def traced_ack(self, *args, **kwargs):\n"
                "    ack(self, *args, **kwargs)\n"
                f"    with Path({str(ack_trace)!r}).open('a') as marker:\n"
                "        marker.write('ack\\n')\n"
                "BlockingChannel.basic_ack = traced_ack\n"
            )
            channel.basic_publish(
                "",
                queue,
                orjson.dumps(
                    {
                        "type": "remove",
                        "user_profile_id": receipt.user_profile_id,
                        "message_ids": [receipt.message_id],
                    }
                ),
                pika.BasicProperties(delivery_mode=2),
                mandatory=True,
            )
            if use_rust:
                args = [
                    queue,
                    "--",
                    sys.executable,
                    str(root / "manage.py"),
                    "process_mobile_notification_jobs",
                    "--skip-checks",
                    queue,
                ]
                if shards > 1:
                    wrong_queue = f"{base_queue}_shard{receipt.user_profile_id % shards}"
                    if wrong_queue.endswith("0"):
                        wrong_queue = f"{base_queue}_shard{shards}"
                    startup = len(server.startup_requests)
                    failed = subprocess.run(
                        [binary, *args[:-1], wrong_queue],
                        env=env,
                        check=False,
                        timeout=25,
                    )
                    assert failed.returncode == 1
                    assert len(server.startup_requests) == startup + 2
                    assert channel.queue_declare(queue, passive=True).method.message_count == 1
                program = binary
            else:
                program = Path(sys.executable)
                args = [
                    str(root / "manage.py"),
                    "process_queue",
                    "--skip-checks",
                    "--queue_name",
                    base_queue,
                    "--worker_num",
                    str(receipt.user_profile_id % shards + 1),
                ]
            server.reject_removal = True
            sent, startup = len(server.requests), len(server.startup_requests)

            def clear(receipt: "UserMessage" = receipt) -> bool:
                receipt.refresh_from_db()
                return not receipt.flags.active_mobile_push_notification

            with worker_process(program, env, *args):
                wait_until(clear, timeout=25)
                if not use_rust:
                    wait_until(
                        lambda: (
                            ack_trace.exists() and ack_trace.read_text().splitlines() == ["ack"] * 2
                        )
                    )
            assert server.startup_requests[startup:] == [
                "/api/v1/remotes/server/analytics/status",
                "/api/v1/remotes/server/analytics",
            ]
            assert not server.reject_removal
            first, second = server.requests[sent:]
            assert first == second and first[0] == "/api/v1/remotes/push/notify"
            assert orjson.loads(first[1])["android_devices"] == [device.token]
            assert native_trace.read_text().splitlines() == ["send", "send"]
            assert not PushDeviceToken.objects.filter(id=device.id).exists()
            assert counters.aggregate(total=Sum("value", default=0))["total"] == before + 1
            info = channel.queue_declare(queue, passive=True).method
            assert info.message_count == info.consumer_count == 0
    print("Rust and Django push workers completed and acknowledged the same retried notification.")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", required=True, type=Path)
    parser.add_argument("--rust-worker", type=Path)
    args = parser.parse_args()
    root = args.fixture_root.resolve(strict=True)
    validate_local_root(root)
    validate_fixture(root)
    assert os.environ["ZULIP_RUST_PUSH_BOUNCER"] == "1"
    django.setup()
    verify_private_database()
    with tempfile.TemporaryDirectory(prefix="push-bouncer-", dir=root) as work:
        cert, key = create_certificate(Path(work))
        with proxy(cert, key) as server:
            check_transport(server, cert)
            if args.rust_worker is not None:
                check_queue(root, Path(work), cert, server, args.rust_worker.resolve(strict=True))
    print("Push bouncer delivery, CONNECT role, authentication, and error responses matched.")


if __name__ == "__main__":
    main()

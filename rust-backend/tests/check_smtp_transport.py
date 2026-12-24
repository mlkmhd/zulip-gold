# ruff: noqa: INP001
"""Verify Rust SMTP against a loopback server and a disposable RabbitMQ vhost."""

import argparse
import os
import signal
import smtplib
import ssl
import subprocess
import sys
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from email import policy
from email.parser import BytesParser
from pathlib import Path
from queue import Queue
from socketserver import StreamRequestHandler, ThreadingTCPServer
from statistics import median
from threading import Thread
from time import perf_counter
from typing import Any
from urllib.parse import unquote, urlsplit

import django
import orjson
import pika
from check_user_activity_worker import worker_process
from django.core.mail import EmailMultiAlternatives
from django.core.mail.backends.smtp import EmailBackend
from pika.adapters.blocking_connection import BlockingChannel
from read_proxy_fixture import (
    validate_fixture,
    validate_local_root,
    verify_private_database,
    wait_until,
)
from typing_extensions import override


class FixtureSMTP(ThreadingTCPServer):
    received: Queue[tuple[bytes, tuple[bytes, ...], bytes]]

    def __init__(
        self, mode: str, tls: ssl.SSLContext | None, *, reject_first: bool = False
    ) -> None:
        self.mode = mode
        self.tls = tls
        self.reject_first = reject_first
        self.received = Queue()
        self.rejections = 0
        self.connections = 0
        self.quits = 0
        super().__init__(("127.0.0.1", 0), FixtureHandler)

    @override
    def get_request(self) -> tuple[Any, Any]:
        conn, address = super().get_request()
        self.connections += 1
        if self.mode == "implicit":
            assert self.tls is not None
            conn = self.tls.wrap_socket(conn, server_side=True)
        return conn, address


class FixtureHandler(StreamRequestHandler):
    server: FixtureSMTP

    @override
    def handle(self) -> None:
        if self.server.mode == "stall":
            assert self.rfile.read() == b""
            return
        self.wfile.write(b"220 loopback SMTP\r\n")
        sender = b""
        recipients: list[bytes] = []
        while raw := self.rfile.readline():
            command = raw.rstrip(b"\r\n")
            verb = command.split(b" ", 1)[0].upper()
            if verb == b"EHLO":
                if self.server.mode == "legacy":
                    reply = b"500 Use HELO\r\n"
                elif self.server.mode == "starttls" and not isinstance(
                    self.connection, ssl.SSLSocket
                ):
                    reply = b"250-loopback\r\n250 STARTTLS\r\n"
                else:
                    reply = b"250-loopback\r\n250 8BITMIME\r\n"
            elif verb == b"HELO":
                reply = b"250 loopback\r\n"
            elif verb == b"STARTTLS":
                assert self.server.tls is not None
                self.wfile.write(b"220 Start TLS\r\n")
                try:
                    self.connection = self.server.tls.wrap_socket(self.connection, server_side=True)
                except ssl.SSLError:
                    return
                self.rfile.close()
                self.rfile = self.connection.makefile("rb")
                self.wfile.close()
                self.wfile = self.connection.makefile("wb", buffering=0)
                continue
            elif verb == b"MAIL":
                sender = command.partition(b":")[2].split()[0]
                recipients.clear()
                reply = b"250 Sender accepted\r\n"
            elif verb == b"RCPT":
                if self.server.reject_first and self.server.rejections == 0:
                    self.server.rejections += 1
                    reply = b"450 Fixture rejected first attempt\r\n"
                else:
                    recipients.append(command.partition(b":")[2].split()[0])
                    reply = b"250 Recipient accepted\r\n"
            elif verb == b"DATA":
                assert sender and recipients
                if self.server.mode in ("starttls", "implicit"):
                    assert isinstance(self.connection, ssl.SSLSocket)
                self.wfile.write(b"354 Send MIME\r\n")
                body = bytearray()
                for line in self.rfile:
                    if line == b".\r\n":
                        break
                    assert line.endswith(b"\r\n")
                    body.extend(line[1:] if line.startswith(b"..") else line)
                else:
                    raise AssertionError("MIME body terminated before the final dot")
                self.wfile.write(b"250 Message accepted\r\n")
                self.server.received.put((sender, tuple(recipients), bytes(body)))
                continue
            elif verb == b"QUIT":
                self.server.quits += 1
                if self.server.mode != "drop-quit":
                    self.wfile.write(b"221 Goodbye\r\n")
                return
            elif verb == b"RSET":
                sender = b""
                recipients.clear()
                reply = b"250 Reset\r\n"
            elif verb == b"NOOP":
                reply = b"250 OK\r\n"
            else:
                raise AssertionError(command)
            self.wfile.write(reply)


@contextmanager
def smtp(
    mode: str, tls: ssl.SSLContext | None = None, *, reject_first: bool = False
) -> Iterator[FixtureSMTP]:
    with FixtureSMTP(mode, tls, reject_first=reject_first) as server:
        thread = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.1})
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def check_native_transport(root: Path) -> None:
    from zerver.lib.native_smtp import send_smtp

    def backend(server: FixtureSMTP, mode: str, host: str = "127.0.0.1") -> EmailBackend:
        return EmailBackend(
            host=host,
            port=server.server_address[1],
            timeout=2,
            username="",
            password="",
            use_tls=(mode == "starttls"),
            use_ssl=(mode == "implicit"),
        )

    message = EmailMultiAlternatives(
        "نامۀ آزمایشی",
        "مثال\n.dot-prefixed body\n",
        "Sender <sender@example.test>",
        ["Recipient <recipient@example.test>"],
        headers={"Date": "Thu, 01 Jan 2026 00:00:00 +0000", "Message-ID": "<fixture@localhost>"},
    )
    expected = message.message().as_bytes(linesep="\r\n")
    key, cert = root / "smtp.key", root / "smtp.crt"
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
            "/CN=127.0.0.1",
            "-addext",
            "subjectAltName=IP:127.0.0.1",
        ],
        check=True,
        capture_output=True,
    )
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    with smtp("starttls", tls) as server:
        try:
            send_smtp(backend(server, "starttls"), [message])
        except OSError:
            assert server.received.empty()
        else:
            raise AssertionError("untrusted SMTP certificate was accepted")

    os.environ["SSL_CERT_FILE"] = str(cert)
    for mode in ("plain", "starttls", "implicit", "drop-quit"):
        with smtp(mode, tls) as server:
            connection = backend(server, mode)
            if mode != "drop-quit":
                assert connection.send_messages([message]) == 1
                assert server.received.get(timeout=5)[2] == expected
            assert send_smtp(connection, [message]) == 1
            assert server.received.get(timeout=5) == (
                b"<sender@example.test>",
                (b"<recipient@example.test>",),
                expected,
            )
            assert server.received.empty()

    with smtp("starttls", tls) as server:
        try:
            send_smtp(backend(server, "starttls", "localhost"), [message])
        except OSError:
            assert server.received.empty()
        else:
            raise AssertionError("SMTP certificate for a different hostname was accepted")
    with smtp("legacy") as server:
        connection = backend(server, "plain")
        assert send_smtp(connection, [message]) is None
        assert connection.send_messages([message]) == 1
        assert server.received.get(timeout=5)[2] == expected
    with smtp("plain", reject_first=True) as server:
        try:
            send_smtp(backend(server, "plain"), [message])
        except smtplib.SMTPResponseException as error:
            assert error.smtp_code == 450
            assert b"Fixture rejected first attempt" in error.smtp_error
            assert server.received.empty()
        else:
            raise AssertionError("SMTP rejection was not reported")

    def cancel(signum: int, frame: Any) -> None:
        raise InterruptedError("fixture alarm")

    with smtp("stall") as server:
        start = perf_counter()
        previous = signal.signal(signal.SIGALRM, cancel)
        signal.setitimer(signal.ITIMER_REAL, 0.15)
        try:
            send_smtp(backend(server, "plain"), [message])
        except InterruptedError as error:
            assert str(error) == "fixture alarm"
            assert perf_counter() - start < 1
        else:
            raise AssertionError("SMTP socket was not interrupted by the worker alarm")
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
            signal.signal(signal.SIGALRM, previous)
        connection = backend(server, "plain")
        connection.timeout = 0.15
        try:
            send_smtp(connection, [message])
        except TimeoutError:
            assert server.received.empty()
        else:
            raise AssertionError("SMTP greeting timeout was not enforced")

    with smtp("plain") as server:
        connection = backend(server, "plain")
        assert send_smtp(connection, [message, message]) is None
        connection.username, connection.password = "unused", "unused"
        assert send_smtp(connection, [message]) is None
        connection.username, connection.password = "", ""
        times: dict[str, list[float]] = {"Django": [], "Rust": []}
        for _ in range(20):
            for label, samples in times.items():
                start = perf_counter()
                result = (
                    connection.send_messages([message])
                    if label == "Django"
                    else send_smtp(connection, [message])
                )
                samples.append(perf_counter() - start)
                assert result == 1
                assert server.received.get(timeout=5)[2] == expected

    print(
        ", ".join(f"{label} median {median(data) * 1000:.2f} ms" for label, data in times.items())
    )


def check_email_worker(root: Path, work: Path, rust_worker: Path | None) -> None:
    from zerver.lib.partial import partial

    def publish_message(channel: BlockingChannel, queue_name: str, body: bytes) -> None:
        channel.basic_publish(
            "", queue_name, body, pika.BasicProperties(delivery_mode=2), mandatory=True
        )

    url = os.environ["ZULIP_RUST_AMQP_URL"]
    address = urlsplit(url)
    vhost = unquote(address.path.removeprefix("/"))
    assert address.scheme == "amqp" and address.hostname == "127.0.0.1" and vhost not in ("", "/")
    worker_settings = work / "smtp_worker_settings.py"
    native_trace = work / "native_trace"
    ack_trace = work / "ack_trace"
    mode_messages = []
    timings: dict[str, list[float]] = {"Django": [], "Rust": []}
    modes = [
        ("email_senders", "0", None),
        ("email_senders", "1", None),
        ("email_senders", "0", None),
        ("deferred_email_senders", "1", rust_worker),
    ]
    if rust_worker is not None:
        modes[2:2] = [
            ("email_senders", "0", rust_worker),
            ("email_senders", "1", rust_worker),
        ]
        modes.append(("deferred_email_senders", "persistent", rust_worker))
    with pika.BlockingConnection(pika.URLParameters(url)) as broker:
        channel = broker.channel()
        channel.confirm_delivery()
        for queue_name, mode, consumer in modes:
            queue = channel.queue_declare(queue_name, durable=True).method
            assert queue.message_count == queue.consumer_count == 0
            persistent = mode == "persistent"
            backend = (
                "zproject.email_backends.PersistentSMTPEmailBackend"
                if persistent
                else "django.core.mail.backends.smtp.EmailBackend"
            )
            with smtp("plain", reject_first=not persistent) as server:
                native_trace.unlink(missing_ok=True)
                ack_trace.unlink(missing_ok=True)
                worker_settings.write_text(
                    "from importlib import import_module\n"
                    "from pathlib import Path\n"
                    "from pika.adapters.blocking_connection import BlockingChannel\n"
                    f"globals().update({{key: value for key, value in vars(import_module({os.environ['DJANGO_SETTINGS_MODULE']!r})).items() if key.isupper()}})\n"
                    "USING_RABBITMQ = True\nSTAGING = False\n"
                    "RABBITMQ_HOST = '127.0.0.1'\nRABBITMQ_USE_TLS = False\n"
                    f"RABBITMQ_PORT = {address.port or 5672}\nRABBITMQ_VHOST = {vhost!r}\n"
                    f"EMAIL_BACKEND = {backend!r}\nEMAIL_MAX_CONNECTION_LIFETIME_IN_MINUTES = None\n"
                    "EMAIL_HOST = '127.0.0.1'\nEMAIL_TIMEOUT = 5\n"
                    "EMAIL_HOST_USER = EMAIL_HOST_PASSWORD = ''\nEMAIL_USE_SSL = EMAIL_USE_TLS = False\n"
                    f"EMAIL_PORT = {server.server_address[1]}\n"
                    "from zerver.lib import native_smtp\n"
                    "deliver = native_smtp._deliver_smtp\n"
                    "if deliver is not None:\n"
                    "    def traced(*args):\n"
                    f"        with Path({str(native_trace)!r}).open('a') as marker:\n"
                    "            marker.write('send\\n')\n"
                    "        return deliver(*args)\n"
                    "    native_smtp._deliver_smtp = traced\n"
                    "ack = BlockingChannel.basic_ack\n"
                    "def traced_ack(self, *args, **kwargs):\n"
                    "    ack(self, *args, **kwargs)\n"
                    f"    with Path({str(ack_trace)!r}).open('a') as marker:\n"
                    "        marker.write('ack\\n')\n"
                    "BlockingChannel.basic_ack = traced_ack\n"
                )
                event = {
                    "template_prefix": "zerver/emails/notify_change_in_email",
                    "language": "en",
                    "to_emails": ["recipient@example.test"],
                    "context": {"new_email": "updated@example.test"},
                }
                body = orjson.dumps(event)

                publish = partial(publish_message, channel, queue_name, body)

                env = {
                    **os.environ,
                    "DJANGO_SETTINGS_MODULE": worker_settings.stem,
                    "PYTHONPATH": f"{work}:{os.environ['PYTHONPATH']}",
                    "ZULIP_RUST_SMTP_TRANSPORT": "1" if persistent else mode,
                }
                publish()
                if consumer is None:
                    program = Path(sys.executable)
                    args = [
                        str(root / "manage.py"),
                        "process_queue",
                        "--skip-checks",
                        "--queue_name",
                        queue_name,
                    ]
                else:
                    program = consumer
                    args = [
                        queue_name,
                        "--",
                        sys.executable,
                        str(root / "manage.py"),
                        "process_email_jobs",
                        "--skip-checks",
                        queue_name,
                    ]
                    if queue_name == "email_senders" and mode == "1":
                        dead_processor = (
                            "import sys; out=sys.stdout.buffer; out.write(b'ZEM1'); out.flush(); "
                            "source=sys.stdin.buffer; source.read(int.from_bytes(source.read(4), 'big')); "
                            "sys.exit(1)"
                        )
                        failed = subprocess.run(
                            [consumer, queue_name, "--", sys.executable, "-c", dead_processor],
                            env=env,
                            check=False,
                            timeout=15,
                        )
                        assert failed.returncode == 1
                        delivery, _, redelivered = channel.basic_get(queue_name)
                        assert delivery is not None and delivery.redelivered and redelivered == body
                        assert server.received.empty()
                        channel.basic_nack(delivery.delivery_tag, requeue=True)
                    if queue_name == "deferred_email_senders" and not persistent:
                        wrong_queue = subprocess.run(
                            [consumer, *args[:-1], "email_senders"],
                            env=env,
                            check=False,
                            timeout=15,
                        )
                        assert wrong_queue.returncode == 1
                        assert (
                            channel.queue_declare(queue_name, passive=True).method.message_count
                            == 1
                        )

                accepted = 1
                with worker_process(program, env, *args):
                    _, recipients, data = server.received.get(timeout=20)
                    assert recipients == (b"<recipient@example.test>",)
                    assert server.rejections == int(not persistent)
                    if persistent:
                        publish()
                        assert server.received.get(timeout=10)[1] == recipients
                        accepted += 1
                    engine = "Django" if consumer is None else "Rust"
                    if rust_worker is not None and mode == "0" and not timings[engine]:
                        for _ in range(5):
                            start = perf_counter()
                            publish()
                            assert server.received.get(timeout=10)[1] == recipients
                            timings[engine].append(perf_counter() - start)
                        accepted += 5
                    if consumer is None:
                        ack_count = accepted + server.rejections
                        wait_until(
                            lambda count=ack_count: (
                                ack_trace.exists()
                                and ack_trace.read_text().splitlines() == ["ack"] * count
                            ),
                        )
                    assert server.received.empty()
                queue = channel.queue_declare(queue_name, passive=True).method
                assert queue.message_count == queue.consumer_count == 0
                if mode == "1":
                    assert native_trace.read_text().splitlines() == ["send"] * (
                        accepted + server.rejections
                    )
                else:
                    assert not native_trace.exists()
                if persistent:
                    assert server.connections == server.quits == 1
                mime = BytesParser(policy=policy.default).parsebytes(data)
                mode_messages.append(
                    (
                        mime["Subject"],
                        [
                            (part.get_content_type(), part.get_content())
                            for part in mime.iter_parts()
                        ],
                    )
                )
    assert all(message == mode_messages[0] for message in mode_messages)
    assert "updated@example.test" in str(mode_messages[0][1])
    if rust_worker is not None:
        print(
            "Median receipt from a warm queue worker, "
            + ", ".join(f"{mode} {median(data) * 1000:.2f} ms" for mode, data in timings.items())
        )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", required=True, type=Path)
    parser.add_argument("--rust-worker", type=Path)
    args = parser.parse_args()
    root = args.fixture_root.resolve(strict=True)
    validate_local_root(root)
    validate_fixture(root)
    assert os.environ["ZULIP_RUST_SMTP_TRANSPORT"] == "1"
    django.setup()
    verify_private_database()
    with tempfile.TemporaryDirectory(prefix="smtp-", dir=root) as work:
        check_native_transport(Path(work))
        check_email_worker(
            root,
            Path(work),
            args.rust_worker.resolve(strict=True) if args.rust_worker is not None else None,
        )
    print(
        "SMTP delivery, rejection and retry, TLS policies, cancellation, and Django rollback matched."
    )


if __name__ == "__main__":
    main()

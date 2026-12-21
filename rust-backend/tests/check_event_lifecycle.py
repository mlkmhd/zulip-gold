# ruff: noqa: INP001
"""Replay the event API over a real loopback Tornado server in a private fixture."""

import argparse
import asyncio
import base64
import json
import os
from collections.abc import Callable
from pathlib import Path
from secrets import token_hex
from socket import AF_INET
from statistics import median
from time import perf_counter, time
from types import SimpleNamespace
from unittest.mock import patch
from urllib.parse import urlencode, urlsplit

import django
from django.conf import settings
from django.test import Client, override_settings
from read_proxy_fixture import validate_fixture, validate_local_root, verify_private_database
from tornado.httpclient import AsyncHTTPClient, HTTPRequest, HTTPResponse
from tornado.httpserver import HTTPServer
from tornado.netutil import bind_sockets


async def wait_until(condition: Callable[[], bool]) -> None:
    async with asyncio.timeout(5):
        while not condition():
            await asyncio.sleep(0.005)


async def replay(
    owner_id: int,
    realm_id: int,
    host: str,
    owner: str,
    peer: str,
    session: str,
    gateway: Path | None,
) -> float:
    from zerver.lib import native_event_queue
    from zerver.tornado import event_queue, event_transport, handlers
    from zerver.tornado.application import create_tornado_application
    from zerver.tornado.descriptors import get_descriptor_by_handler_id

    descriptor = event_queue.allocate_client_descriptor(
        {
            "user_profile_id": owner_id,
            "realm_id": realm_id,
            "event_types": [],
            "client_type_name": "website",
            "apply_markdown": True,
            "client_gravatar": True,
            "slim_presence": False,
            "all_public_streams": False,
            "queue_timeout": None,
            "last_connection_time": time(),
        }
    )
    expected_connection = (
        "EventPollConnection"
        if os.environ.get("ZULIP_RUST_EVENT_POLLING") == "1"
        else "PythonPollConnection"
    )
    assert type(descriptor._poll_connection).__name__ == expected_connection
    expected_storage = (
        "RustStoredEventQueue"
        if os.environ.get("ZULIP_RUST_EVENT_STORAGE") == "1"
        else "EventQueue"
    )
    assert type(descriptor.event_queue).__name__ == expected_storage
    queue_id = descriptor.event_queue.id
    sockets = bind_sockets(0, address="127.0.0.1", family=AF_INET)
    tornado_port = sockets[0].getsockname()[1]
    port = tornado_port
    process = None
    transport = None
    if gateway is not None:
        [reservation] = bind_sockets(0, address="127.0.0.1", family=AF_INET)
        port = reservation.getsockname()[1]
        reservation.close()
        transport = event_transport.EventTransport(port, token_hex(32))
        process = await asyncio.create_subprocess_exec(
            gateway,
            env={
                **os.environ,
                "ZULIP_RUST_EVENT_PORT": str(port),
                "ZULIP_RUST_EVENT_TRANSPORT_SECRET": transport.secret,
                "ZULIP_RUST_EVENT_TORNADO_PORTS": str(tornado_port),
            },
        )

    server = HTTPServer(create_tornado_application())
    server.add_sockets(sockets)
    client = AsyncHTTPClient(force_instance=True)
    browser_csrf = token_hex(16)

    def request(
        method: str = "GET",
        user: str = owner,
        *,
        cursor: int | None = None,
        dont_block: bool = False,
        browser: bool = False,
        selected_queue: str | None = queue_id,
    ) -> asyncio.Future[HTTPResponse]:
        params: dict[str, int | str] = {}
        if selected_queue is not None:
            params["queue_id"] = selected_queue
        if cursor is not None:
            params["last_event_id"] = cursor
        if dont_block:
            params["dont_block"] = "true"
        route = "/json/events" if browser else "/api/v1/events"
        headers = {"Host": host, "User-Agent": "phase-four-test"}
        if browser:
            headers["Cookie"] = (
                f"{settings.SESSION_COOKIE_NAME}={session}; {settings.CSRF_COOKIE_NAME}={browser_csrf}"
            )
            headers["X-CSRFToken"] = browser_csrf
        else:
            headers["Authorization"] = user
        return client.fetch(
            HTTPRequest(
                f"http://127.0.0.1:{port}{route}?{urlencode(params)}",
                method=method,
                headers=headers,
                request_timeout=8,
            ),
            raise_error=False,
        )

    def events(response: HTTPResponse, *, waited: bool = True) -> list[dict[str, object]]:
        body = json.loads(response.body)
        assert response.code == 200, (response.code, body)
        assert body == {
            "result": "success",
            "msg": "",
            "events": body["events"],
            **({"queue_id": queue_id} if waited else {}),
        }
        return body["events"]

    def connected_handler() -> int:
        handler_id = descriptor.current_handler_id
        assert handler_id is not None
        return handler_id

    async def wait_for_gateway() -> None:
        async with asyncio.timeout(5):
            while True:
                try:
                    _, writer = await asyncio.open_connection("127.0.0.1", port)
                except ConnectionRefusedError:
                    if process is not None:
                        assert process.returncode is None
                    await asyncio.sleep(0.005)
                else:
                    writer.close()
                    await writer.wait_closed()
                    break

    try:
        if process is not None:
            await wait_for_gateway()
        # A fresh process starts with handler zero. An old disconnect must
        # leave the request that superseded it attached to the queue.
        with (
            patch.object(handlers, "current_handler_id", 0),
            patch.object(event_transport, "transport", transport),
        ):
            first = request(cursor=-1)
            await wait_until(lambda: descriptor.current_handler_id == 0)
            if process is not None:
                first_handler = handlers.get_handler_by_id(0)
                assert first_handler is not None
                # The Tornado HTTP response has finished while the public poll
                # is still attached and waiting on the Rust listener.
                await wait_until(lambda: first_handler._finished)
                assert first_handler._event_handed_off and not first.done()
                assert len(event_transport.pending_polls) == 1
            for method in ("GET", "DELETE"):
                forbidden = await request(method, peer, cursor=-1 if method == "GET" else None)
                assert forbidden.code == 400
                assert json.loads(forbidden.body)["code"] == "BAD_EVENT_QUEUE_ID"
            invalid = await request(cursor=100)
            assert invalid.code == 400 and json.loads(invalid.body)["msg"] == (
                "Event 100 was not in this queue"
            )
            assert not first.done() and get_descriptor_by_handler_id(0) is descriptor
            second = request(cursor=-1)
            assert events(await first) == []
            await wait_until(lambda: descriptor.current_handler_id not in (None, 0))
            second_handler = connected_handler()
            assert get_descriptor_by_handler_id(0) is None
            descriptor.disconnect_handler(client_closed=True, expected_handler=0)
            assert descriptor.current_handler_id == second_handler
            message = {
                "id": 123,
                "content": "رویداد آزمایشی",
                "sender_id": owner_id,
                "content_type": "text/plain",
            }
            internal = {"email_notified": True}
            descriptor.add_event(
                {"type": "message", "message": message, "internal_data": internal},
                prepared_message=native_event_queue.prepare_storage_message(message),
            )
            assert events(await second) == [{"id": 0, "type": "message", "message": message}]
            assert descriptor.event_queue.contents(True)[0]["internal_data"] == internal
            assert get_descriptor_by_handler_id(second_handler) is None

            _, socket_writer = await asyncio.open_connection("127.0.0.1", port)
            try:
                socket_writer.write(
                    (
                        f"GET /api/v1/events?queue_id={queue_id}&last_event_id=0 HTTP/1.1\r\n"
                        f"Host: {host}\r\nAuthorization: {owner}\r\nUser-Agent: phase-four-test\r\n\r\n"
                    ).encode("ascii")
                )
                await socket_writer.drain()
                await wait_until(lambda: descriptor.current_handler_id is not None)
                closed_handler = connected_handler()
            finally:
                socket_writer.close()
                await socket_writer.wait_closed()
            await wait_until(lambda: descriptor.current_handler_id is None)
            assert get_descriptor_by_handler_id(closed_handler) is None

            with (
                patch.object(event_queue, "HEARTBEAT_MIN_FREQ_SECS", 0.02),
                patch.object(event_queue, "random", SimpleNamespace(randint=lambda a, b: 0)),
            ):
                assert events(await request(cursor=0)) == [{"id": 1, "type": "heartbeat"}]

            durations = []
            for _ in range(21):
                started = perf_counter()
                assert events(await request(cursor=1, dont_block=True), waited=False) == []
                durations.append(perf_counter() - started)

            pending = request(cursor=1)
            await wait_until(lambda: descriptor.current_handler_id is not None)
            removed_handler = connected_handler()
            deleted = await request("DELETE")
            assert deleted.code == 200 and json.loads(deleted.body)["result"] == "success"
            assert events(await pending) == []
            assert queue_id not in event_queue.clients
            assert get_descriptor_by_handler_id(removed_handler) is None
            absent = await request(cursor=1)
            assert absent.code == 400 and json.loads(absent.body)["code"] == "BAD_EVENT_QUEUE_ID"

            registered = await request(dont_block=True, browser=True, selected_queue=None)
            assert registered.code == 200 and json.loads(registered.body)["events"] == []
            browser_queue_id = json.loads(registered.body)["queue_id"]
            browser_queue = event_queue.clients[browser_queue_id]
            assert browser_queue.user_profile_id == owner_id
            browser_poll = request(cursor=-1, browser=True, selected_queue=browser_queue_id)
            await wait_until(lambda: browser_queue.current_handler_id is not None)
            content = "رویداد آزمایشی " * 2048
            browser_queue.add_event({"type": "fixture", "value": content})
            populated = await browser_poll
            assert populated.code == 200 and json.loads(populated.body)["events"] == [
                {"type": "fixture", "value": content, "id": 0}
            ]
            browser_poll = request(cursor=0, browser=True, selected_queue=browser_queue_id)
            await wait_until(lambda: browser_queue.current_handler_id is not None)
            browser_delete = await request("DELETE", browser=True, selected_queue=browser_queue_id)
            assert (
                browser_delete.code == 200
                and json.loads(browser_delete.body)["result"] == "success"
            )
            browser_result = await browser_poll
            assert browser_result.code == 200 and json.loads(browser_result.body) == {
                "result": "success",
                "msg": "",
                "events": [],
                "queue_id": browser_queue_id,
            }
            assert "Cookie" in browser_result.headers["Vary"]
            assert browser_queue_id not in event_queue.clients
            assert not event_transport.pending_polls
    finally:
        client.close()
        server.stop()
        await server.close_all_connections()
        if process is not None and process.returncode is None:
            process.terminate()
            async with asyncio.timeout(10):
                assert await process.wait() == 0
    return median(durations[1:]) * 1000


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", required=True, type=Path)
    parser.add_argument("--gateway", type=Path)
    args = parser.parse_args()
    root = args.fixture_root.resolve(strict=True)
    gateway = args.gateway.resolve(strict=True) if args.gateway is not None else None
    validate_local_root(root)
    validate_fixture(root)
    django.setup()
    verify_private_database()

    from zerver.models import UserProfile

    def basic(user: UserProfile) -> str:
        return (
            "Basic " + base64.b64encode(f"{user.delivery_email}:{user.api_key}".encode()).decode()
        )

    owner = UserProfile.objects.get(realm__string_id="zulip", delivery_email="hamlet@zulip.com")
    peer = UserProfile.objects.get(realm=owner.realm, delivery_email="cordelia@zulip.com")
    host = urlsplit(owner.realm.url).netloc
    with override_settings(
        ROOT_URLCONF="zproject.tornado_urls", ALLOWED_HOSTS=[host], SECURE_SSL_REDIRECT=False
    ):
        browser = Client()
        browser.force_login(owner, backend="zproject.backends.DevAuthBackend")
        try:
            session = browser.cookies[settings.SESSION_COOKIE_NAME].value
            milliseconds = asyncio.run(
                replay(owner.id, owner.realm_id, host, basic(owner), basic(peer), session, gateway)
            )
        finally:
            browser.logout()
    mode = "Rust" if os.environ.get("ZULIP_RUST_EVENT_POLLING") == "1" else "Python"
    server_name = "Rust HTTP" if gateway is not None else "Tornado HTTP"
    print(
        f"{server_name} with {mode} polling matched expected behavior. Median poll {milliseconds:.2f} ms."
    )


if __name__ == "__main__":
    main()

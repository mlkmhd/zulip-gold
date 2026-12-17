# ruff: noqa: INP001
"""Replay configured call creation against a private loopback provider."""

from __future__ import annotations

import json
from base64 import b64encode
from collections.abc import Iterator
from contextlib import contextmanager
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from queue import Queue
from statistics import median
from threading import Thread
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_VIDEO_CALL_CONFIG"
MAP = "video-call-create-map.conf"
ROUTES = "video-call-create-routes.conf"
NEXTCLOUD_PATH = "/ocs/v2.php/apps/spreed/api/v4/room"
GROUP_PATH = "/groups/room/default"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
CREDENTIALS = ("fixture-user", "fixture-password", "fixture-access-key", "fixture-secret-key")


class Provider:
    def __init__(self, url: str) -> None:
        self.url = url
        self.payloads: Queue[tuple[str, str, str | None, dict[str, object]]] = Queue()
        self.replies: Queue[tuple[int, bytes]] = Queue()

    def settings(self) -> dict[str, str]:
        user, password, access, secret = CREDENTIALS
        return {
            "NEXTCLOUD_SERVER": self.url + "/public",
            "NEXTCLOUD_TALK_USERNAME": user,
            "NEXTCLOUD_TALK_PASSWORD": password,
            "CONSTRUCTOR_GROUPS_URL": self.url + "/groups/",
            "CONSTRUCTOR_GROUPS_ACCESS_KEY": access,
            "CONSTRUCTOR_GROUPS_SECRET_KEY": secret,
        }

    def environment(self, stage: Path) -> dict[str, str]:
        source = self.settings()
        path = stage / "video-call-config.json"
        path.touch(mode=0o600)
        path.write_text(
            json.dumps(
                {
                    "nextcloud": {
                        "server": source["NEXTCLOUD_SERVER"],
                        "username": source["NEXTCLOUD_TALK_USERNAME"],
                        "password": source["NEXTCLOUD_TALK_PASSWORD"],
                    },
                    "constructor_groups": {
                        "server": source["CONSTRUCTOR_GROUPS_URL"],
                        "access_key": source["CONSTRUCTOR_GROUPS_ACCESS_KEY"],
                        "secret_key": source["CONSTRUCTOR_GROUPS_SECRET_KEY"],
                    },
                }
            )
        )
        return {CONFIG: str(path)}


@contextmanager
def mock_provider() -> Iterator[Provider]:
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_: object) -> None:
            pass

        def do_POST(self) -> None:
            length = int(self.headers["Content-Length"])
            provider.payloads.put(
                (
                    self.path,
                    self.headers["Authorization"],
                    self.headers.get("OCS-APIRequest"),
                    json.loads(self.rfile.read(length)),
                )
            )
            status, body = provider.replies.get(timeout=3)
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        provider = Provider(f"http://127.0.0.1:{server.server_port}")
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield provider
        finally:
            server.shutdown()
            thread.join(timeout=3)


def exercise(
    provider: Provider,
    proxy: PrivateReadProxy,
    actor: Actor,
    secondary: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.models.clients import get_client

    account, password, access, secret = CREDENTIALS
    client = get_client("website")
    counter = counters[actor.id]
    charges = 0
    snapshots: list[tuple[dict[str, object], dict[str, str | None]]] = []
    room_token = {"ocs": {"data": {"token": "room0123"}}}
    call_url = f"{provider.url}/groups/fixture-room"

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request(
                "POST",
                actor.host,
                FORM,
                "/api/v1/calls/nextcloud_talk/create",
                body="room_name=preflight",
            )[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        *,
        nextcloud: bool,
        web: bool = False,
        room_name: str = "#Test > team check-in 🙂",
        provider_status: int = 200,
        result: dict[str, object] | bytes | None = None,
        status: int = 200,
    ) -> float:
        nonlocal charges
        api = "/json" if web else "/api/v1"
        slug = "nextcloud_talk" if nextcloud else "constructorgroups"
        path = f"{api}/calls/{slug}/create?client=website&extra=1"
        payload = {"room_name": room_name} if nextcloud else {}
        server_result = (
            (room_token if nextcloud else {"url": call_url}) if result is None else result
        )
        body = (
            server_result
            if isinstance(server_result, bytes)
            else json.dumps(server_result).encode()
        )
        provider.replies.put((provider_status, body))
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "POST",
            actor.host,
            {**(actor.web if web else actor.basic), **FORM},
            path,
            body=urlencode(payload),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response, peer)
        counter.record_allowed(before, response, path, status=status)
        charges += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            since=since,
            label=path,
            query="create_nextcloud_talk_url"
            if nextcloud
            else "make_constructor_groups_video_call",
        )
        seen_path, authorization, ocs, params = provider.payloads.get(timeout=3)
        result = json.loads(response[1])
        if nextcloud:
            assert seen_path == NEXTCLOUD_PATH and ocs == "true"
            assert authorization == "Basic " + b64encode(f"{account}:{password}".encode()).decode()
            expected_name = room_name if len(room_name) <= 255 else room_name[:252] + "..."
            assert params == {"roomType": 3, "roomName": expected_name}
            expected_url = f"{provider.url}/index.php/call/room0123"
        else:
            assert seen_path == GROUP_PATH and ocs is None
            assert (
                authorization
                == f"Bearer {access}|{sha256(f'{access}|{secret}'.encode()).hexdigest()}"
            )
            name = f"{actor.user.full_name}'s Zulip room"
            assert params == {
                "creator_email": actor.user.delivery_email,
                "name": name,
                "fallback_name": f"{name} ({actor.user.realm_id}-{actor.id})",
            }
            expected_url = call_url
        if status == 200:
            assert result == {
                "result": "success",
                "msg": "",
                "url": expected_url,
                "ignored_parameters_unsupported": ["extra"],
            }
        snapshots.append(
            (
                result,
                {
                    key: response[2][key]
                    for key in ("Content-Type", "Content-Language", "Vary", "Cache-Control")
                },
            )
        )
        assert provider.replies.empty() and provider.payloads.empty()
        events.assert_empty()
        return elapsed

    def replay(upstream: str) -> float:
        samples = [
            request(upstream, nextcloud=True, web=True),
            request(upstream, nextcloud=False),
            request(upstream, nextcloud=True, room_name="آ" * 280),
            request(upstream, nextcloud=False, web=True),
        ]
        request(
            upstream, nextcloud=True, provider_status=400, result=b"Invalid request", status=400
        )
        request(upstream, nextcloud=True, result={"ocs": {"data": {}}}, status=400)
        request(upstream, nextcloud=False, web=True, result={"name": "missing URL"}, status=400)
        request(upstream, nextcloud=False, provider_status=503, result=b"Unavailable", status=400)
        return median(samples[1:])

    ready()
    django_ms = replay(proxy.django_address)
    reference, snapshots = snapshots, []
    with rust_http_service(environment) as port:
        upstream = f"127.0.0.1:{port}"
        proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
        ready()
        rust_ms = replay(upstream)
        assert snapshots == reference, [
            (expected, actual)
            for expected, actual in zip(reference, snapshots, strict=True)
            if expected != actual
        ]
    proxy.disable_route(ROUTES)
    ready()
    request(proxy.django_address, nextcloud=True)
    counter.verify_total(charges)
    assert counters[secondary.id].sample().arrival is None
    activity.assert_empty()
    events.assert_empty()
    print(
        f"{proxy.requests} video call TLS requests, {activity.count} charges and activities, matching private provider traffic"
    )
    print(f"Median video call: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")

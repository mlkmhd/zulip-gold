# ruff: noqa: INP001
"""Replay both summary aliases against a loopback provider and private PostgreSQL."""

import argparse
import gzip
import json
import os
import sys
import tempfile
from collections import deque
from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from statistics import median
from threading import Thread
from time import perf_counter
from typing import Any
from urllib.parse import urlencode
from uuid import uuid4

import certifi
import django
from check_draft_workflow import actor
from django.conf import settings
from django.test import Client, override_settings
from read_proxy_fixture import validate_fixture, validate_local_root, verify_private_database
from typing_extensions import override

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/messages/summary"
WEB = "/json/messages/summary"
PROPERTY = "ai_credit_usage::day"
KEY = "fixture-key"
MODEL = "fixture-model"
PARAMETERS = {"temperature": 0.1, "max_tokens": 500}
CREDITS = 7 * 10 + 3 * 20


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", required=True, type=Path)
    parser.add_argument("--listener", required=True, type=Path)
    args = parser.parse_args()
    root = args.fixture_root.resolve(strict=True)
    validate_local_root(root)
    validate_fixture(root)
    django.setup()
    verify_private_database()

    from analytics.lib.counts import COUNT_STATS
    from zerver.actions.message_send import (
        check_send_private_message,
        check_send_stream_message_by_id,
    )
    from zerver.actions.streams import bulk_add_subscriptions
    from zerver.lib.create_user import create_user
    from zerver.lib.streams import create_stream_if_needed
    from zerver.lib.user_groups import get_system_user_group_for_user
    from zerver.models import NamedUserGroup, Realm, UserGroupMembership
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups

    os.environ["ZULIP_RUST_HTTP_BIN"] = str(args.listener.resolve(strict=True))
    realm = Realm.objects.get(string_id="zulip")
    suffix = uuid4().hex[:8]
    sender = create_user(f"summary-{suffix}@zulip.com", None, realm, "Résumé Sender")
    peer = create_user(f"summary-peer-{suffix}@zulip.com", None, realm, "Résumé Peer")
    for user in (sender, peer):
        UserGroupMembership.objects.create(
            user_profile=user, user_group=get_system_user_group_for_user(user)
        )
    everyone = NamedUserGroup.objects.get(
        realm=realm, name=SystemGroups.EVERYONE, is_system_group=True
    )
    nobody = NamedUserGroup.objects.get(realm=realm, name=SystemGroups.NOBODY, is_system_group=True)
    channel, created = create_stream_if_needed(
        realm, f"Summary replay {suffix}", can_send_message_group=everyone
    )
    assert created
    bulk_add_subscriptions(realm, [channel], [sender], acting_user=None)
    private, created = create_stream_if_needed(
        realm,
        f"Private summary {suffix}",
        invite_only=True,
        can_send_message_group=everyone,
        can_subscribe_group=nobody,
        can_add_subscribers_group=nobody,
    )
    assert created
    bulk_add_subscriptions(realm, [private], [peer], acting_user=None)
    client = get_client("website")
    topic = "تحویل"
    for index in range(103):
        check_send_stream_message_by_id(sender, client, channel.id, topic, f"پیام {index}")
    check_send_stream_message_by_id(sender, client, channel.id, "Different topic", "Wrong topic")
    check_send_stream_message_by_id(peer, client, private.id, topic, "Private channel summary")
    check_send_private_message(peer, client, sender, "Private summary text")
    topics = json.dumps([["channel", channel.name], ["topic", topic]])
    direct = json.dumps([{"operator": "dm", "operand": [peer.id]}])
    empty = json.dumps([["channel", channel.name], ["topic", "missing"]])
    hidden = json.dumps([["channel", private.name], ["topic", topic]])
    statuses: deque[int] = deque()
    requests: list[dict[str, Any]] = []
    django_times: list[float] = []
    rust_times: list[float] = []

    class Provider(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            assert self.path == "/fixture/v1/chat/completions"
            assert self.headers["Authorization"] == f"Bearer {KEY}"
            requests.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
            status = statuses.popleft()
            payload = (
                {
                    "id": "fixture",
                    "object": "chat.completion",
                    "created": 1739870100,
                    "model": MODEL,
                    "choices": [
                        {
                            "index": 0,
                            "finish_reason": "stop",
                            "message": {"role": "assistant", "content": "یک **خلاصه**\n\n- مورد"},
                        }
                    ],
                    "usage": {"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 10},
                }
                if status == 200
                else {"error": {"message": "Synthetic provider error"}}
            )
            content = gzip.compress(json.dumps(payload).encode())
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Encoding", "gzip")
            self.send_header("Content-Length", str(len(content)))
            self.send_header("Retry-After", "0.001")
            self.end_headers()
            self.wfile.write(content)

        @override
        def log_message(self, format: str, *args: Any) -> None:
            pass

    def request(
        port: int, endpoint: str, narrow: str, headers: dict[str, str]
    ) -> tuple[int, dict[str, Any], str | None]:
        conn = HTTPConnection("127.0.0.1", port, timeout=15)
        try:
            conn.request(
                "GET",
                f"{endpoint}?{urlencode({'narrow': narrow})}",
                headers={"Host": realm.host, **headers},
            )
            response = conn.getresponse()
            body = response.read()
            return (
                response.status,
                json.loads(body) if body else {},
                response.getheader("X-Accel-Redirect"),
            )
        finally:
            conn.close()

    usage = COUNT_STATS[PROPERTY]
    initial_group = realm.can_summarize_topics_group_id
    try:
        Realm.objects.filter(id=realm.id).update(can_summarize_topics_group=everyone)
        with (
            ThreadingHTTPServer(("127.0.0.1", 0), Provider) as provider,
            tempfile.TemporaryDirectory(dir=root) as tmp,
            actor(sender) as authenticated,
        ):
            provider_base = f"http://127.0.0.1:{provider.server_port}/fixture/v1"
            secret = Path(tmp) / "session-key"
            secret.write_text(settings.SECRET_KEY)
            secret.chmod(0o600)
            policy = {
                "base_url": provider_base,
                "model": MODEL,
                "parameters": PARAMETERS,
                "ca_bundle": certifi.where(),
                "input_cost": 10,
                "output_cost": 20,
                "monthly_cost": 6 * CREDITS / 1_000_000_000,
                "render_command": [
                    sys.executable,
                    str(root / "manage.py"),
                    "render_message_summary",
                    "--skip-checks",
                ],
            }
            environment = {
                "ZULIP_RUST_SUMMARY_CONFIG": json.dumps(policy),
                "ZULIP_RUST_SUMMARY_API_KEY": KEY,
                "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(secret),
                "ZULIP_RUST_DJANGO_AUTH_BACKENDS": json.dumps(settings.AUTHENTICATION_BACKENDS),
                "ZULIP_RUST_SESSION_COOKIE_NAME": settings.SESSION_COOKIE_NAME,
                "ZULIP_RUST_CSRF_COOKIE_NAME": settings.CSRF_COOKIE_NAME,
            }
            thread = Thread(target=provider.serve_forever)
            thread.start()
            try:
                with (
                    override_settings(
                        TOPIC_SUMMARIZATION_MODEL=MODEL,
                        TOPIC_SUMMARIZATION_API_KEY=KEY,
                        TOPIC_SUMMARIZATION_API_BASE=provider_base,
                        TOPIC_SUMMARIZATION_PARAMETERS=PARAMETERS,
                        INPUT_COST_PER_GIGATOKEN=10,
                        OUTPUT_COST_PER_GIGATOKEN=20,
                        MAX_PER_USER_MONTHLY_AI_COST=policy["monthly_cost"],
                    ),
                    rust_http_service(environment) as port,
                ):
                    for index, (route, narrow, headers) in enumerate(
                        [
                            (API, topics, authenticated.basic),
                            (WEB, topics, authenticated.web),
                            (API, direct, authenticated.basic),
                        ]
                    ):
                        statuses.extend([429, 200, 429, 200])
                        started = perf_counter()
                        expected = Client().get(
                            route, {"narrow": narrow}, headers={"Host": realm.host, **headers}
                        )
                        django_times.append((perf_counter() - started) * 1_000)
                        assert expected.status_code == 200, expected.content
                        started = perf_counter()
                        actual = request(port, route, narrow, headers)
                        rust_times.append((perf_counter() - started) * 1_000)
                        assert actual == (200, expected.json(), None), actual
                        assert not statuses
                        assert requests[-4:] == [requests[-1]] * 4
                        assert usage.current_month_accumulated_count_for_user(sender) == (
                            2 * (index + 1) * CREDITS
                        )
                        if narrow == topics:
                            messages = json.loads(requests[-1]["messages"][1]["content"])
                            assert messages == [
                                {"sender": sender.full_name, "content": f"پیام {i}"}
                                for i in range(3, 103)
                            ]

                    assert request(port, API, topics, {})[0] == 401
                    assert request(port, WEB, topics, {})[::2] == (
                        501,
                        "@zulip_django_message_summary_web",
                    )
                    exhausted = request(port, API, topics, authenticated.basic)
                    assert exhausted[0] == 400
                    assert exhausted[1]["msg"] == "Reached monthly limit for AI credits."
                    assert len(requests) == 12

                policy["monthly_cost"] = None
                environment["ZULIP_RUST_SUMMARY_CONFIG"] = json.dumps(policy)
                with rust_http_service(environment) as port:
                    prior = len(requests)
                    Realm.objects.filter(id=realm.id).update(can_summarize_topics_group=nobody)
                    denied = request(port, API, topics, authenticated.basic)
                    assert denied[0] == 400 and denied[1]["msg"] == "Insufficient permission"
                    Realm.objects.filter(id=realm.id).update(can_summarize_topics_group=everyone)
                    missing = request(port, API, empty, authenticated.basic)
                    assert missing[0] == 400
                    assert missing[1]["msg"] == "No messages in conversation to summarize"
                    assert len(requests) == prior

                    compatibility = json.dumps([["search", "fixture"]])
                    for delegated in (compatibility, hidden):
                        assert request(port, API, delegated, authenticated.basic)[::2] == (
                            501,
                            "@zulip_django_message_summary_api",
                        )
                    statuses.append(400)
                    assert request(port, API, topics, authenticated.basic)[0] == 500
                    assert len(requests) == prior + 1 and not statuses
                    assert usage.current_month_accumulated_count_for_user(sender) == 6 * CREDITS
                    statuses.extend([200, 200])
                    with ThreadPoolExecutor(max_workers=2) as executor:
                        api = executor.submit(request, port, API, topics, authenticated.basic)
                        web = executor.submit(request, port, WEB, topics, authenticated.web)
                        assert api.result() == web.result() == (200, expected.json(), None)
                    assert len(requests) == prior + 3 and not statuses
                    assert usage.current_month_accumulated_count_for_user(sender) == 8 * CREDITS

                policy["render_command"] = ["/bin/false"]
                environment["ZULIP_RUST_SUMMARY_CONFIG"] = json.dumps(policy)
                with rust_http_service(environment) as port:
                    prior = len(requests)
                    statuses.append(200)
                    failure = request(port, API, topics, authenticated.basic)
                    assert failure[0] == 500 and failure[2] is None
                    assert len(requests) == prior + 1 and not statuses
                    assert usage.current_month_accumulated_count_for_user(sender) == 9 * CREDITS
            finally:
                provider.shutdown()
                thread.join()
    finally:
        Realm.objects.filter(id=realm.id).update(can_summarize_topics_group=initial_group)

    print("Both summary aliases matched Django prompts, Markdown, retries, and PostgreSQL credits.")
    print(
        f"Median summary response with one retry: Django {median(django_times):.2f} ms, "
        f"Rust HTTP with Django renderer {median(rust_times):.2f} ms."
    )
    print(f"Rust HTTP first response including renderer startup: {rust_times[0]:.2f} ms.")


if __name__ == "__main__":
    main()

# ruff: noqa: INP001
"""Verify Rust-created BigBlueButton links using Django's signer."""

from __future__ import annotations

import json
import re
from statistics import median
from time import perf_counter, time
from urllib.parse import parse_qs, urlencode, urlsplit

from check_draft_workflow import Actor, Events
from django.core.signing import Signer
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_BIGBLUEBUTTON_LINKS"
MAP = "bigbluebutton-link-map.conf"
ROUTES = "bigbluebutton-link-routes.conf"
API = "/api/v1/calls/bigbluebutton/create"
WEB = "/json/calls/bigbluebutton/create"


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.models.clients import get_client

    client = get_client("website")
    signer = Signer()
    errors: list[dict[str, object]] = []
    charges = dict.fromkeys(counters, 0)
    ids: set[str] = set()

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("GET", admin.host, {}, API)[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        actor: Actor,
        name: str | None,
        *,
        web: bool = False,
        voice: bool | None = None,
        status: int = 200,
        head: bool = False,
    ) -> float:
        alias = WEB if web else API
        headers = actor.web if web else actor.basic
        params = {"client": "website", "extra": "1"}
        if name is not None:
            params["meeting_name"] = name
        if voice is not None:
            params["voice_only"] = json.dumps(voice)
        path = f"{alias}?{urlencode(params)}"
        counter = counters[actor.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe("HEAD" if head else "GET", actor.host, headers, path)
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, alias, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="get_bigbluebutton_url",
            since=since,
            label=alias,
        )
        if head:
            assert not response[1]
            return elapsed
        reply = json.loads(response[1])
        if status != 200:
            errors.append(reply)
            return elapsed
        url = urlsplit(reply.pop("url"))
        assert url.path == "/calls/bigbluebutton/join"
        assert not url.scheme and not url.netloc and not url.fragment
        signed = parse_qs(url.query, strict_parsing=True)["bigbluebutton"]
        assert len(signed) == 1
        payload = signer.unsign_object(signed[0])
        identifier = payload.pop("meeting_id")
        assert re.fullmatch(r"zulip-[1-9][0-9]{11}", identifier)
        assert identifier not in ids
        ids.add(identifier)
        assert payload == {
            "moderator": actor.id,
            "name": name,
            "lock_settings_disable_cam": voice or False,
        }
        assert reply == {
            "result": "success",
            "msg": "",
            "ignored_parameters_unsupported": ["extra"],
        }
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        samples = [
            request(upstream, member, "General > meeting"),
            request(upstream, admin, "جلسه 🐙", web=True, voice=True),
            request(upstream, member, 'Quotes, [brackets], + and & "text"', voice=False),
            request(upstream, admin, "Header only", web=True, head=True),
        ]
        request(fallback, admin, None, status=400)
        return median(samples[1:3])

    ready()
    django_ms = replay(proxy.django_address, proxy.django_address)
    reference, errors = errors, []
    with rust_http_service(
        {key: value for key, value in environment.items() if key != "ZULIP_RUST_WEB_POST_SCHEME"}
    ) as port:
        upstream = f"127.0.0.1:{port}"
        proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
        ready()
        rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
        assert errors == reference
    proxy.disable_route(ROUTES)
    ready()
    request(proxy.django_address, member, "Rollback", web=True)
    for id, counter in counters.items():
        counter.verify_total(charges[id])
    activity.assert_empty()
    events.assert_empty()
    print(
        f"{proxy.requests} BigBlueButton TLS requests, {activity.count} quota charges and activities, "
        f"{len(ids)} links verified with Django's signer"
    )
    print(f"Median BigBlueButton link: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")

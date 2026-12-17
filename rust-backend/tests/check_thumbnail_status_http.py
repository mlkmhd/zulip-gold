# ruff: noqa: INP001
"""Compare standalone thumbnail readiness, permissions and accounting through TLS."""

from __future__ import annotations

import json
from io import StringIO
from pathlib import Path
from statistics import median
from time import perf_counter, time

from check_draft_workflow import Actor, Events
from django.core.management import call_command
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_THUMBNAIL_READINESS_CONFIG"
MAP = "thumbnail-status-read-map.conf"
ROUTES = "thumbnail-status-read-routes.conf"


def thumbnail_environment(stage: Path) -> dict[str, str]:
    out = StringIO()
    call_command("export_rust_thumbnail_readiness", stdout=out)
    config = stage / "thumbnail-readiness.json"
    config.write_text(out.getvalue())
    return {CONFIG: str(config)}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.models import Attachment, ImageAttachment
    from zerver.models.clients import get_client

    realm = admin.user.realm
    client = get_client("website")
    paths: list[str] = []
    charges = dict.fromkeys(counters, 0)
    bodies: list[dict[str, object]] = []

    def stored(width: int, height: int, animated: bool = False) -> dict[str, str | int | None]:
        return {
            "extension": "webp",
            "max_width": width,
            "max_height": height,
            "animated": animated,
            "content_type": "image/webp",
            "width": 90,
            "height": 70,
            "byte_size": 250,
        }

    def add(
        name: str,
        mime: str,
        variants: list[dict[str, str | int | None]] | None,
        *,
        portrait: bool = False,
        frames: int = 1,
        public: bool = False,
    ) -> str:
        path = f"{realm.id}/stage-three-thumbnail/{name}.png"
        Attachment.objects.create(
            realm=realm,
            owner=admin.user,
            path_id=path,
            file_name=f"{name}.png",
            content_type=mime,
            size=250,
            is_realm_public=True if public else None,
        )
        paths.append(path)
        if variants is not None:
            ImageAttachment.objects.create(
                realm=realm,
                path_id=path,
                content_type=mime,
                original_width_px=100 if portrait else 180,
                original_height_px=180 if portrait else 100,
                frames=frames,
                thumbnail_metadata=variants,
            )
        return path

    def ready(path: str) -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("GET", admin.host, {}, f"/api/v1/thumbnail/status/{path}")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        path: str,
        upstream: str,
        *,
        actor: Actor = admin,
        expected: bool | None = None,
        alias: str = "/api/v1",
        method: str = "GET",
    ) -> float:
        route = f"{alias}/thumbnail/status/{path}?client=website&extra=1"
        status = 400 if expected is None else 200
        counter = counters[actor.id]
        headers = actor.basic if alias == "/api/v1" else actor.web
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(method, actor.host, headers, route)
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, route, response[1])
        counter.record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="check_thumbnail_status",
            since=since,
            label=route,
        )
        if method == "HEAD":
            assert response[1] == b""
        else:
            body = json.loads(response[1])
            bodies.append(body)
            if expected is not None:
                assert body == {
                    "result": "success",
                    "msg": "",
                    "has_thumbnail": expected,
                    "ignored_parameters_unsupported": ["extra"],
                }
        return elapsed

    try:
        still = stored(840, 560)
        anim = stored(840, 560, True)
        portrait = stored(3024, 4032)
        normal = add("still", "image/png", [still])
        empty = add("empty", "image/png", [])
        animated = add("animated", "image/gif", [still, anim], frames=2)
        missing_anim = add("missing-anim", "image/gif", [still], frames=2)
        transcode = add("portrait", "image/tiff; x=ok", [still, portrait], portrait=True)
        unsupported = add("legacy", "image/png", [{**still, "byte_size": None}])
        not_image = add("document", "text/plain", None)
        public = add("public", "image/png", [still], public=True)

        def replay(upstream: str, fallback: str) -> float:
            request(normal, upstream, expected=True)
            request(normal, upstream, expected=True, alias="/json", method="HEAD")
            request(empty, upstream, expected=False, alias="/json")
            request(animated, upstream, expected=True)
            request(missing_anim, upstream, expected=False, alias="/json")
            request(transcode, upstream, expected=True)
            request(public, upstream, actor=member, alias="/json", expected=True)
            request(normal, fallback, actor=member)
            request(not_image, fallback, alias="/json")
            request(unsupported, fallback, expected=True)
            request(f"{realm.id}/stage-three-thumbnail/missing.png", fallback)
            assert Attachment.objects.get(path_id=normal).is_realm_public is False
            return median(request(normal, upstream, expected=True) for _ in range(5))

        ready(normal)
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, bodies = bodies, []
        listener = {
            name: value
            for name, value in environment.items()
            if name != "ZULIP_RUST_WEB_POST_SCHEME"
        }
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            Attachment.objects.filter(path_id=normal).update(is_realm_public=None)
            ready(normal)
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert bodies == reference
        proxy.disable_route(ROUTES)
        ready(normal)
        request(normal, proxy.django_address, alias="/json", expected=True)
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} thumbnail readiness TLS requests, {activity.count} quota charges and activities"
        )
        print(f"Median thumbnail readiness: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        ImageAttachment.objects.filter(path_id__in=paths).delete()
        Attachment.objects.filter(path_id__in=paths).delete()

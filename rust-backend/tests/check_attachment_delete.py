# ruff: noqa: INP001
"""Compare local attachment deletion, disk changes, quota and storage usage."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING
from uuid import uuid4

from check_draft_workflow import Actor, Events
from django.conf import settings
from django.core.cache import cache
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import Attachment

CONFIG = "ZULIP_RUST_ATTACHMENT_DELETE_CONFIG"
MAP = "attachment-delete-map.conf"
ROUTES = "attachment-delete-routes.conf"
OK = {"result": "success", "msg": ""}


def attachment_delete_environment(stage: Path) -> dict[str, str]:
    from zerver.lib.cache import KEY_PREFIX

    sample = cache.make_key(f"{KEY_PREFIX}realm_used_upload_space:0")
    manifest = stage / "attachment-delete.json"
    manifest.touch(mode=0o600)
    manifest.write_text(
        json.dumps(
            {
                "root": str(stage / "uploads"),
                "address": settings.CACHES["default"]["LOCATION"],
                "key_prefixes": [sample.removesuffix("realm_used_upload_space:0")],
            }
        )
    )
    return {CONFIG: str(manifest)}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.cache import cache_get, get_realm_used_upload_space_cache_key
    from zerver.models import Attachment, ImageAttachment
    from zerver.models.clients import get_client

    root = Path(json.loads(Path(environment[CONFIG]).read_text())["root"])
    root.mkdir(exist_ok=True)
    realm = member.user.realm
    usage_key = get_realm_used_upload_space_cache_key(realm.id)
    client = get_client("website")
    files: list[Attachment] = []
    charges = dict.fromkeys(counters, 0)
    errors: list[dict[str, object]] = []

    def upload(
        *, on_disk: bool = True, image: bool = False, thumbnail_ready: bool = False
    ) -> tuple[Attachment, Path]:
        token = uuid4().hex[:24]
        filename = "synthetic.png" if image else "synthetic.txt"
        path_id = f"{realm.id}/aa/{token}/{filename}"
        size = len(b"synthetic content")
        path = root / "files" / path_id
        if on_disk:
            path.parent.mkdir(parents=True)
            path.write_bytes(b"synthetic content")
            path.with_name(path.name + ".info").write_bytes(b"synthetic metadata")
        mime = "image/png" if image else "text/plain"
        item = Attachment.objects.create(
            realm=realm,
            owner=member.user,
            path_id=path_id,
            file_name=filename,
            content_type=mime,
            size=size,
        )
        files.append(item)
        if image:
            ImageAttachment.objects.create(
                realm=realm,
                path_id=path_id,
                content_type=mime,
                original_width_px=100,
                original_height_px=50,
                frames=1,
                thumbnail_metadata=[],
            )
            if thumbnail_ready:
                thumbnail = root / "files" / "thumbnail" / path_id
                thumbnail.mkdir(parents=True)
                (thumbnail / "840x560.webp").write_bytes(b"synthetic thumbnail")
        return item, path

    def ready(item: Attachment) -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("DELETE", member.host, {}, f"/api/v1/attachments/{item.id}")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        item: Attachment,
        upstream: str,
        *,
        actor: Actor = member,
        alias: str = "/api/v1",
        status: int = 200,
    ) -> float:
        route = f"{alias}/attachments/{item.id}?client=website&extra=1"
        headers = actor.basic if alias == "/api/v1" else actor.web
        counter = counters[actor.id]
        before = counter.sample()
        usage = realm.currently_used_upload_space_bytes()
        assert cache_get(usage_key) == (usage,)
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe("DELETE", actor.host, headers, route)
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1], route)
        body = json.loads(response[1])
        counter.record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id, client_id=client.id, query="remove", since=since, label=route
        )
        if status != 200:
            errors.append(body)
            assert cache_get(usage_key) == (usage,)
            assert Attachment.objects.filter(id=item.id).exists()
            events.assert_empty()
            return elapsed
        assert body == OK
        assert not Attachment.objects.filter(id=item.id).exists()
        updated = usage - item.size
        assert cache_get(usage_key) in (None, (updated,))
        assert realm.currently_used_upload_space_bytes() == updated
        notice = events.next()
        assert set(notice["users"]) == {actor.id}
        assert notice["event"] == {
            "type": "attachment",
            "op": "remove",
            "attachment": {"id": item.id},
            "upload_space_used": updated,
        }
        events.count += 1
        events.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        present, path = upload()
        request(present, fallback, actor=admin, status=400)
        assert path.is_file() and path.with_name(path.name + ".info").is_file()
        timings = [request(present, upstream)]
        assert not path.exists() and not path.with_name(path.name + ".info").exists()
        missing, absent = upload(on_disk=False)
        timings.append(request(missing, upstream, alias="/json"))
        assert not absent.exists()
        image, image_path = upload(image=True, thumbnail_ready=True)
        request(image, fallback, alias="/json")
        assert not image_path.exists()
        assert not (root / "files" / "thumbnail" / image.path_id).exists()
        assert not ImageAttachment.objects.filter(path_id=image.path_id).exists()
        pending, pending_path = upload(image=True)
        request(pending, upstream)
        assert (
            not pending_path.exists()
            and not pending_path.with_name(pending_path.name + ".info").exists()
        )
        assert not ImageAttachment.objects.filter(path_id=pending.path_id).exists()
        absent_image, absent_image_path = upload(on_disk=False, image=True)
        request(absent_image, upstream, alias="/json")
        assert not absent_image_path.exists()
        assert not ImageAttachment.objects.filter(path_id=absent_image.path_id).exists()
        for number in range(4):
            test, proof = upload()
            alias = "/json" if number % 2 else "/api/v1"
            timings.append(request(test, upstream, alias=alias))
            assert not proof.exists()
        return median(timings[1:])

    try:
        probe, _ = upload(on_disk=False)
        ready(probe)
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, errors = errors, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(probe)
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert errors == reference
        rollback, path = upload()
        before = counters[member.id].sample()
        assert (
            proxy.request("DELETE", member.host, member.web, f"/json/attachments/{rollback.id}")[0]
            == 502
        )
        assert path.exists() and counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready(rollback)
        request(rollback, proxy.django_address, alias="/json")
        assert not path.exists()
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} local attachment deletion TLS requests, {activity.count} quota charges and activities, {events.count} ordered owner events"
        )
        print(f"Median local attachment deletion: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        ImageAttachment.objects.filter(path_id__in=[item.path_id for item in files]).delete()
        Attachment.objects.filter(id__in=[item.id for item in files]).delete()

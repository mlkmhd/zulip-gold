# ruff: noqa: INP001
"""Compare ordinary local uploads with Django using private synthetic files."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING

import pyvips
from check_draft_workflow import Actor, Events
from check_scheduled_message_workflow import take_thumbnail
from django.conf import settings
from django.core.cache import cache
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import Attachment

CONFIG = "ZULIP_RUST_ATTACHMENT_UPLOAD_CONFIG"
MAP = "attachment-upload-map.conf"
ROUTES = "attachment-upload-routes.conf"
API = "/api/v1/user_uploads"
WEB = "/json/user_uploads"
BOUNDARY = "stage-three-synthetic-upload"
ROOT = Path(__file__).resolve().parents[2]


def attachment_upload_environment(stage: Path) -> dict[str, str]:
    from zerver.lib.cache import KEY_PREFIX

    sample = cache.make_key(f"{KEY_PREFIX}realm_used_upload_space:0")
    config = stage / "attachment-upload.json"
    config.touch(mode=0o600)
    config.write_text(
        json.dumps(
            {
                "root": str(stage / "uploads"),
                "address": settings.CACHES["default"]["LOCATION"],
                "key_prefixes": [sample.removesuffix("realm_used_upload_space:0")],
                "max_file_bytes": settings.MAX_FILE_UPLOAD_SIZE * 1024 * 1024,
            }
        )
    )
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
    from zerver.lib.cache import cache_get, get_realm_used_upload_space_cache_key
    from zerver.lib.thumbnail import libvips_check_image
    from zerver.lib.upload import maybe_add_charset
    from zerver.models import Attachment, ImageAttachment
    from zerver.models.clients import get_client

    root = Path(json.loads(Path(environment[CONFIG]).read_text())["root"])
    root.mkdir(exist_ok=True)
    images = ROOT / "static" / "images" / "test-images"
    png = (images / "avatars" / "example_profile_picture.png").read_bytes()
    small_png = (images / "checkbox.png").read_bytes()
    rotated = pyvips.Image.new_from_buffer(small_png, "").embed(0, 0, 72, 50).copy()
    rotated.set_type(pyvips.GValue.gint_type, "orientation", 6)
    jpeg = rotated.jpegsave_buffer()
    expected_images = {}
    for sample in (png, small_png, jpeg):
        with libvips_check_image(sample, truncated_animation=True) as original:
            width, height = original.width, original.height
            if "orientation" in original.get_fields() and 5 <= original.get("orientation") <= 8:
                width, height = height, width
            expected_images[sample] = (width, height, original.get_n_pages())
    events.channel.queue_declare("thumbnail", durable=True)
    realm = member.user.realm
    usage_key = get_realm_used_upload_space_cache_key(realm.id)
    original_quota = realm.custom_upload_quota_gb
    client = get_client("website")
    items: list[Attachment] = []
    errors: list[dict[str, object]] = []
    charges = dict.fromkeys(counters, 0)

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", member.host, {}, API)[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        name: str,
        data: bytes,
        mime: str,
        *,
        actor: Actor = member,
        route: str = API,
        status: int = 200,
    ) -> float:
        headers = actor.web if route == WEB else actor.basic
        body = (
            (
                f"--{BOUNDARY}\r\n"
                f'Content-Disposition: form-data; name="file"; filename="{name}"\r\n'
                f"Content-Type: {mime}\r\n\r\n"
            ).encode()
            + data
            + f"\r\n--{BOUNDARY}--\r\n".encode()
        )
        counter = counters[actor.id]
        before = counter.sample()
        usage = realm.currently_used_upload_space_bytes()
        assert cache_get(usage_key) == (usage,)
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "POST",
            actor.host,
            {**headers, "Content-Type": f"multipart/form-data; boundary={BOUNDARY}"},
            f"{route}?client=website&extra=1",
            body=body,
        )
        elapsed = (perf_counter() - start) * 1000
        reply = json.loads(response[1])
        if response[0] == 200 and isinstance(reply.get("url"), str):
            path_id = reply["url"].removeprefix("/user_uploads/")
            items.append(Attachment.objects.get(realm=realm, owner=actor.user, path_id=path_id))
        assert (response[0], peer) == (status, upstream), (response[0], peer, reply)
        counter.record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="upload_file_backend",
            since=since,
            label=route,
        )
        if status != 200:
            errors.append(reply)
            assert cache_get(usage_key) == (usage,)
            events.assert_empty()
            return elapsed
        item = items[-1]
        assert reply == {
            "result": "success",
            "msg": "",
            "url": f"/user_uploads/{item.path_id}",
            "uri": f"/user_uploads/{item.path_id}",
            "filename": name,
        }
        assert item.size == len(data) and item.file_name == name
        assert item.content_type == (
            maybe_add_charset(mime, data) if mime == "text/plain" else mime
        )
        suffix = "-file" if name.lower().endswith(".info") else ""
        assert item.path_id.endswith(f"/{name}{suffix}")
        assert (root / "files" / item.path_id).read_bytes() == data
        assert item.is_realm_public is False and item.is_web_public is False
        preview = ImageAttachment.objects.filter(realm=realm, path_id=item.path_id)
        if data in expected_images:
            image = preview.get()
            assert (
                image.original_width_px,
                image.original_height_px,
                image.frames,
            ) == expected_images[data]
            assert image.thumbnail_metadata == [] and image.content_type == mime
            wait_until(lambda: take_thumbnail(events, image.id, item.path_id))
        else:
            assert not preview.exists()
        assert events.channel.queue_declare("thumbnail", passive=True).method.message_count == 0
        updated = usage + len(data)
        assert cache_get(usage_key) in (None, (updated,))
        assert realm.currently_used_upload_space_bytes() == updated
        notice = events.next()
        assert set(notice["users"]) == {actor.id}
        assert notice["event"] == {
            "type": "attachment",
            "op": "add",
            "attachment": item.to_dict(),
            "upload_space_used": updated,
        }
        events.count += 1
        events.assert_empty()
        return elapsed

    def clear() -> None:
        for item in items:
            (root / "files" / item.path_id).unlink(missing_ok=True)
            ImageAttachment.objects.filter(realm=realm, path_id=item.path_id).delete()
            item.delete()
        items.clear()

    def replay(upstream: str, fallback: str) -> tuple[float, float]:
        realm.custom_upload_quota_gb = 0
        realm.save(update_fields=["custom_upload_quota_gb"])
        request(fallback, "over-limit.txt", b"abc", "text/plain", status=400)
        realm.custom_upload_quota_gb = None
        realm.save(update_fields=["custom_upload_quota_gb"])
        timings = [request(upstream, "hello.txt", b"A synthetic file.\n", "text/plain")]
        timings.append(
            request(
                upstream,
                "payload.bin",
                b"\x00\xff\xa5",
                "application/octet-stream",
                route=WEB,
                actor=admin,
            )
        )
        request(upstream, "safe.info", b"Synthetic text.", "text/plain", route=WEB)
        request(upstream, "empty.bin", b"", "application/octet-stream")
        request(fallback, "unicode.txt", "café".encode(), "text/plain", route=WEB)
        for codec in ("utf-8-sig", "utf-16", "utf-32"):
            request(upstream, f"unicode-{codec}.txt", "متن آزمایشی".encode(codec), "text/plain")
        request(upstream, "sound.mp3", b"Synthetic audio", "audio/mpeg", route=WEB)
        request(upstream, "example.pdf", b"%PDF-1.4\n% Synthetic document", "application/pdf")
        request(upstream, "example.mp4", b"Synthetic video", "video/mp4")
        timings.extend(
            request(upstream, f"stage-three-{index}.txt", b"Next sample.\n", "text/plain")
            for index in range(4)
        )
        image_timings = [
            request(upstream, "ordinary.png", png, "image/png"),
            request(upstream, "tiny.png", small_png, "image/png", route=WEB),
            request(upstream, "rotated.jpg", jpeg, "image/jpeg", route=WEB),
        ]
        request(fallback, "invalid.png", b"Not an image", "image/png", route=WEB)
        clear()
        return median(timings[1:]), median(image_timings)

    try:
        ready()
        django_ms, django_png_ms = replay(proxy.django_address, proxy.django_address)
        reference, errors = errors, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms, rust_png_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert errors == reference
        proxy.disable_route(ROUTES)
        ready()
        request(
            proxy.django_address,
            "rollback.txt",
            b"Rollback worked.\n",
            "text/plain",
            route=WEB,
            actor=admin,
        )
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} local attachment upload TLS requests, {activity.count} quota charges and activities, {events.count} ordered owner events"
        )
        print(f"Median local attachment upload: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
        print(
            f"Median local image upload: Django {django_png_ms:.2f} ms, Rust {rust_png_ms:.2f} ms"
        )
    finally:
        clear()
        realm.custom_upload_quota_gb = original_quota
        realm.save(update_fields=["custom_upload_quota_gb"])

# ruff: noqa: INP001
"""Compare channel icon uploads using the private Django and Rust listeners."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from uuid import UUID

from check_draft_workflow import Actor, Events
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_CHANNEL_ICON_UPLOAD_CONFIG"
MAP = "channel-icon-upload-map.conf"
ROUTES = "channel-icon-upload-routes.conf"
BOUNDARY = "stage-three-channel-picture"
ROOT = Path(__file__).resolve().parents[2]


def icon_environment(stage: Path) -> dict[str, str]:
    directory = stage / "uploads" / "files"
    directory.mkdir(parents=True, exist_ok=True)
    policy = stage / "channel-icon-upload.json"
    policy.write_text(
        json.dumps(
            {
                "local_root": str(directory),
                "max_file_bytes": settings.MAX_ICON_FILE_SIZE_MIB * 1024 * 1024,
            }
        )
    )
    return {CONFIG: str(policy)}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.channel_icon import channel_icon_path, channel_icon_url
    from zerver.lib.streams import can_access_stream_metadata_user_ids, create_stream_if_needed
    from zerver.lib.thumbnail import resize_avatar
    from zerver.models import RealmAuditLog, Recipient, Stream
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType

    root = Path(json.loads(Path(environment[CONFIG]).read_text())["local_root"])
    images = ROOT / "static" / "images" / "test-images"
    picture = (images / "avatars" / "example_profile_picture.png").read_bytes()
    replacement = (images / "checkbox.png").read_bytes()
    expected = {image: resize_avatar(image) for image in (picture, replacement)}
    realm = admin.user.realm
    client = get_client("website")
    channel, created = create_stream_if_needed(realm, "Stage Three Channel Picture")
    assert created
    private, created = create_stream_if_needed(
        realm, "Stage Three Private Picture", invite_only=True
    )
    assert created
    charges = dict.fromkeys(counters, 0)
    audits: list[int] = []
    errors: list[dict[str, object]] = []

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", admin.host, {}, f"/api/v1/streams/{channel.id}/icon")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        stream: Stream,
        data: bytes,
        *,
        actor: Actor = admin,
        web: bool = False,
        status: int = 200,
    ) -> float:
        base = "/json" if web else "/api/v1"
        route = f"{base}/streams/{stream.id}/icon?client=website&extra=1"
        headers = dict(actor.web if web else actor.basic)
        token = headers.pop("X-CSRFToken", None)
        before = counters[actor.id].sample()
        old_key = stream.icon_key
        body = (
            (
                f"--{BOUNDARY}\r\n"
                'Content-Disposition: form-data; name="file"; filename="icon.png"\r\n'
                "Content-Type: image/png\r\n\r\n"
            ).encode()
            + data
            + f"\r\n--{BOUNDARY}--\r\n".encode()
        )
        if token is not None:
            body = (
                f"--{BOUNDARY}\r\n"
                'Content-Disposition: form-data; name="csrfmiddlewaretoken"\r\n\r\n'
                f"{token}\r\n"
            ).encode() + body
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "POST",
            actor.host,
            {**headers, "Content-Type": f"multipart/form-data; boundary={BOUNDARY}"},
            route,
            body=body,
        )
        elapsed = (perf_counter() - start) * 1000
        reply = json.loads(response[1])
        assert (response[0], peer) == (status, upstream), (response[0], peer, reply)
        counters[actor.id].record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="upload_channel_icon",
            since=since,
            label=route,
        )
        stream.refresh_from_db()
        if status != 200:
            errors.append(reply)
            assert stream.icon_key == old_key
            events.assert_empty()
            return elapsed
        key = stream.icon_key
        assert isinstance(key, UUID) and key.version == 4 and key != old_key
        url = channel_icon_url(stream.id, key)
        assert reply == {
            "result": "success",
            "msg": "",
            "icon_url": url,
            "ignored_parameters_unsupported": ["csrfmiddlewaretoken", "extra"]
            if web
            else ["extra"],
        }
        path = root / channel_icon_path(realm.id, stream.id, key)
        assert path.read_bytes() == expected[data]
        if old_key is not None:
            assert (root / channel_icon_path(realm.id, stream.id, old_key)).is_file()
        audit = RealmAuditLog.objects.filter(
            realm=realm,
            modified_stream=stream,
            event_type=AuditLogEventType.CHANNEL_PROPERTY_CHANGED,
        ).latest("id")
        assert audit.acting_user_id == actor.id
        assert audit.extra_data == {
            "1": str(old_key) if old_key is not None else None,
            "2": str(key),
            "property": "icon_key",
        }
        audits.append(audit.id)
        notice = events.next()
        assert set(notice["users"]) == set(can_access_stream_metadata_user_ids(stream))
        assert notice["event"] == {
            "type": "stream",
            "op": "update",
            "stream_id": stream.id,
            "name": stream.name,
            "property": "icon_url",
            "value": url,
        }
        events.count += 1
        events.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        request(fallback, private, picture, actor=member, status=400)
        request(fallback, channel, b"invalid image", status=400)
        return median(
            [
                request(upstream, channel, picture),
                request(upstream, private, picture, web=True),
                request(upstream, channel, replacement, web=True),
            ]
        )

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, errors = errors, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert errors == reference
        proxy.disable_route(ROUTES)
        ready()
        request(proxy.django_address, channel, picture, web=True)
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} channel icon TLS requests, {activity.count} charges and activities, "
            f"{events.count} matching PNG files, events and audits"
        )
        print(f"Median channel icon upload: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        RealmAuditLog.objects.filter(id__in=audits).delete()
        for stream in (channel, private):
            recipient = stream.recipient_id
            stream.delete()
            Recipient.objects.filter(id=recipient).delete()

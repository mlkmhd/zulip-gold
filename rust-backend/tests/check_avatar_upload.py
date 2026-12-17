# ruff: noqa: INP001
"""Compare uploaded PNG avatar files and events with Django's libvips result."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time

from check_avatar_reset import avatar_reset_environment
from check_draft_workflow import Actor, Events
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_AVATAR_UPLOAD_CONFIG"
MAP = "avatar-upload-map.conf"
ROUTES = "avatar-upload-routes.conf"
API = "/api/v1/users/me/avatar"
WEB = "/json/users/me/avatar"
BOUNDARY = "stage-three-avatar-image"
ROOT = Path(__file__).resolve().parents[2]


def avatar_environment(stage: Path) -> dict[str, str]:
    avatar = avatar_reset_environment(stage)
    manifest = avatar.pop("ZULIP_RUST_AVATAR_RESET_CACHE_MANIFEST")
    directory = stage / "uploads" / "avatars"
    directory.mkdir(parents=True, exist_ok=True)
    policy = stage / "avatar-upload.json"
    policy.write_text(
        json.dumps(
            {
                "local_avatars_root": str(directory),
                "max_file_bytes": settings.MAX_AVATAR_FILE_SIZE_MIB * 1024 * 1024,
            }
        )
    )
    return {CONFIG: str(policy), "ZULIP_RUST_AVATAR_UPLOAD_CACHE_MANIFEST": manifest, **avatar}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.avatar import avatar_url
    from zerver.lib.avatar_hash import user_avatar_path
    from zerver.lib.cache import cache_get, user_profile_by_id_cache_key
    from zerver.lib.thumbnail import MEDIUM_AVATAR_SIZE, resize_avatar
    from zerver.lib.users import get_user_ids_who_can_access_user
    from zerver.models import RealmAuditLog
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.users import get_user_profile_by_id

    root = Path(json.loads(Path(environment[CONFIG]).read_text())["local_avatars_root"])
    images = ROOT / "static" / "images" / "test-images"
    ordinary = (images / "avatars" / "example_profile_picture.png").read_bytes()
    tiny = (images / "checkbox.png").read_bytes()
    cases = {
        image: (resize_avatar(image), resize_avatar(image, MEDIUM_AVATAR_SIZE))
        for image in (ordinary, tiny)
    }
    realm = admin.user.realm
    initial_policy = realm.avatar_changes_disabled
    client = get_client("website")
    resets = {
        user.id: (user.avatar_source, user.avatar_version) for user in (admin.user, member.user)
    }
    charges = dict.fromkeys(counters, 0)
    audits: list[int] = []
    errors: list[dict[str, object]] = []

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", admin.host, {}, API)[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        actor: Actor,
        data: bytes,
        *,
        web: bool = False,
        status: int = 200,
    ) -> float:
        user = actor.user
        route = WEB if web else API
        headers = dict(actor.web if web else actor.basic)
        token = headers.pop("X-CSRFToken", None)
        counter = counters[actor.id]
        before = counter.sample()
        key = user_profile_by_id_cache_key(user.id)
        cached = get_user_profile_by_id(user.id)
        old_version = cached.avatar_version
        path = root / user_avatar_path(cached, future=True)
        assert cache_get(key) is not None
        payload = (
            (
                f"--{BOUNDARY}\r\n"
                'Content-Disposition: form-data; name="file"; filename="avatar.png"\r\n'
                "Content-Type: image/png\r\n\r\n"
            ).encode()
            + data
            + f"\r\n--{BOUNDARY}--\r\n".encode()
        )
        if token is not None:
            payload = (
                f"--{BOUNDARY}\r\n"
                'Content-Disposition: form-data; name="csrfmiddlewaretoken"\r\n\r\n'
                f"{token}\r\n"
            ).encode() + payload
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "POST",
            actor.host,
            {**headers, "Content-Type": f"multipart/form-data; boundary={BOUNDARY}"},
            f"{route}?client=website",
            body=payload,
        )
        elapsed = (perf_counter() - start) * 1000
        body = json.loads(response[1])
        assert (response[0], peer) == (status, upstream), (response[0], peer, body)
        counter.record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="set_avatar_backend",
            since=since,
            label=route,
        )
        if status != 200:
            errors.append(body)
            events.assert_empty()
            assert not path.with_suffix(".png").exists()
            path.with_suffix(".original").unlink(missing_ok=True)
            return elapsed
        assert cache_get(key) is None
        user.refresh_from_db()
        assert user.avatar_source == "U" and user.avatar_version == old_version + 1
        url = avatar_url(user)
        assert body == {"result": "success", "msg": "", "avatar_url": url}
        expected = [
            (path.with_suffix(".original"), data),
            (path.with_suffix(".png"), cases[data][0]),
            (path.with_name(f"{path.name}-medium.png"), cases[data][1]),
        ]
        for file, reference in expected:
            assert file.read_bytes() == reference, file.name
            file.unlink()
        record = RealmAuditLog.objects.filter(
            realm=realm,
            modified_user=user,
            event_type=AuditLogEventType.USER_AVATAR_SOURCE_CHANGED,
        ).latest("id")
        assert record.acting_user_id == actor.id and record.extra_data == {"avatar_source": "U"}
        audits.append(record.id)
        notice = events.next()
        assert set(notice["users"]) == set(get_user_ids_who_can_access_user(user))
        assert notice["event"] == {
            "type": "realm_user",
            "op": "update",
            "person": {
                "user_id": user.id,
                "avatar_source": "U",
                "avatar_version": old_version + 1,
                "avatar_url": url,
                "avatar_url_medium": avatar_url(user, medium=True),
            },
        }
        events.count += 1
        events.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        realm.avatar_changes_disabled = True
        realm.save(update_fields=["avatar_changes_disabled"])
        request(fallback, member, ordinary, status=400)
        request(upstream, admin, ordinary, web=True)
        realm.avatar_changes_disabled = False
        realm.save(update_fields=["avatar_changes_disabled"])
        request(fallback, member, b"invalid image", status=400)
        return median(
            [request(upstream, member, ordinary), request(upstream, member, tiny, web=True)]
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
        request(proxy.django_address, member, ordinary, web=True)
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} avatar upload TLS requests, {activity.count} charges and activities, "
            f"{events.count} verified profile events, audit records and image sets"
        )
        print(f"Median avatar upload: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        RealmAuditLog.objects.filter(id__in=audits).delete()
        for user in (admin.user, member.user):
            user.avatar_source, user.avatar_version = resets[user.id]
            user.save(update_fields=["avatar_source", "avatar_version"])
        realm.avatar_changes_disabled = initial_policy
        realm.save(update_fields=["avatar_changes_disabled"])

# ruff: noqa: INP001
"""Rehearse local realm icon and logo uploads with the multipart web forms."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time

from check_draft_workflow import Actor, Events
from check_realm_asset_write import assets_environment
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_REALM_ASSET_UPLOAD_CONFIG"
MAP = "realm-asset-upload-map.conf"
ROUTES = "realm-assets-routes.conf"
BOUNDARY = "stage-three-realm-assets"
ROOT = Path(__file__).resolve().parents[2]


def upload_environment(stage: Path) -> dict[str, str]:
    directory = stage / "uploads" / "avatars"
    directory.mkdir(parents=True, exist_ok=True)
    config = stage / "realm-asset-upload.json"
    config.write_text(
        json.dumps(
            {
                "local_root": str(directory),
                "max_icon_bytes": settings.MAX_ICON_FILE_SIZE_MIB * 1024 * 1024,
                "max_logo_bytes": settings.MAX_LOGO_FILE_SIZE_MIB * 1024 * 1024,
            }
        )
    )
    return {CONFIG: str(config), **assets_environment(stage)}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.cache import cache_get, user_profile_by_id_cache_key
    from zerver.lib.realm_icon import realm_icon_url
    from zerver.lib.realm_logo import get_realm_logo_url
    from zerver.lib.thumbnail import resize_logo, resize_realm_icon
    from zerver.models import Realm, RealmAuditLog
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.users import active_user_ids, get_user_profile_by_id

    realm = admin.user.realm
    client = get_client("website")
    root = Path(json.loads(Path(environment[CONFIG]).read_text())["local_root"])
    images = ROOT / "static" / "images" / "test-images"
    picture = (images / "avatars" / "example_profile_picture.png").read_bytes()
    tiny = (images / "checkbox.png").read_bytes()
    expected = {data: (resize_realm_icon(data), resize_logo(data)) for data in (picture, tiny)}
    original = {
        name: getattr(realm, name)
        for asset in ("icon", "logo", "night_logo")
        for name in (f"{asset}_version", f"{asset}_source")
    }
    plan = realm.plan_type
    audience = set(active_user_ids(realm.id))
    charges = dict.fromkeys(counters, 0)
    audits: list[int] = []
    errors: list[dict[str, object]] = []
    key = user_profile_by_id_cache_key(member.id)

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", admin.host, {}, "/api/v1/realm/icon")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        asset: str,
        data: bytes,
        *,
        actor: Actor = admin,
        web: bool = False,
        status: int = 200,
    ) -> float:
        api = "/json" if web else "/api/v1"
        icon = asset == "icon"
        night = asset == "night_logo"
        route = f"{api}/realm/{'icon' if icon else 'logo'}?client=website&extra=1"
        headers = dict(actor.web if web else actor.basic)
        token = headers.pop("X-CSRFToken", None)
        payload = bytearray()

        def add_field(name: str, value: str) -> None:
            payload.extend(
                (
                    f"--{BOUNDARY}\r\n"
                    f'Content-Disposition: form-data; name="{name}"\r\n\r\n'
                    f"{value}\r\n"
                ).encode()
            )

        if token is not None:
            add_field("csrfmiddlewaretoken", token)
        payload.extend(
            (
                f"--{BOUNDARY}\r\n"
                'Content-Disposition: form-data; name="file"; filename="asset.png"\r\n'
                "Content-Type: image/png\r\n\r\n"
            ).encode()
            + data
            + b"\r\n"
        )
        if not icon:
            add_field("night", json.dumps(night))
        payload.extend(f"--{BOUNDARY}--\r\n".encode())
        counter = counters[actor.id]
        before = counter.sample()
        cached = get_user_profile_by_id(member.id)
        old_version = getattr(cached.realm, f"{asset}_version")
        assert cache_get(key) is not None
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "POST",
            actor.host,
            {**headers, "Content-Type": f"multipart/form-data; boundary={BOUNDARY}"},
            route,
            body=bytes(payload),
        )
        elapsed = (perf_counter() - start) * 1000
        reply = json.loads(response[1])
        assert (response[0], peer) == (status, upstream), (response[0], peer, reply)
        counter.record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="upload_icon" if icon else "upload_logo",
            since=since,
            label=route,
        )
        realm.refresh_from_db()
        if status != 200:
            assert getattr(realm, f"{asset}_version") == old_version
            events.assert_empty()
            errors.append(reply)
            return elapsed
        url = realm_icon_url(realm) if icon else get_realm_logo_url(realm, night)
        success: dict[str, object] = {"result": "success", "msg": ""}
        if icon:
            success["icon_url"] = url
        else:
            success["ignored_parameters_unsupported"] = (
                ["csrfmiddlewaretoken", "extra"] if web else ["extra"]
            )
        assert reply == success, reply
        assert cache_get(key) is None
        version = getattr(realm, f"{asset}_version")
        assert version == old_version + 1 and getattr(realm, f"{asset}_source") == "U"
        folder = root / str(realm.id) / "realm"
        assert (folder / f"{asset}.original").read_bytes() == data
        assert (folder / f"{asset}.png").read_bytes() == expected[data][0 if icon else 1]
        audit_type = (
            AuditLogEventType.REALM_ICON_SOURCE_CHANGED
            if icon
            else AuditLogEventType.REALM_LOGO_CHANGED
        )
        audit = RealmAuditLog.objects.filter(realm=realm, event_type=audit_type).latest("id")
        assert audit.acting_user_id == actor.id
        assert audit.extra_data == ({"icon_source": "U", "icon_version": version} if icon else {})
        audits.append(audit.id)
        notice = events.next()
        users = notice["users"]
        assert isinstance(users, list)
        assert set(users) == audience
        assert notice["event"] == {
            "type": "realm",
            "op": "update_dict",
            "property": asset,
            "data": {f"{asset}_source": "U", f"{asset}_url": url},
        }
        events.count += 1
        events.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        request(fallback, "icon", tiny, actor=member, status=400)
        samples = [
            request(upstream, "icon", picture, web=True),
            request(upstream, "logo", picture),
            request(upstream, "night_logo", tiny, web=True),
            request(upstream, "icon", tiny),
        ]
        realm.plan_type = Realm.PLAN_TYPE_LIMITED
        realm.save(update_fields=["plan_type"])
        request(fallback, "logo", picture, status=400)
        realm.plan_type = plan
        realm.save(update_fields=["plan_type"])
        return median(samples[1:])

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
        request(proxy.django_address, "icon", picture, web=True)
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} realm image TLS requests, {activity.count} charges and activities, "
            f"{events.count} matching file pairs, events and audits"
        )
        print(f"Median realm image upload: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        RealmAuditLog.objects.filter(id__in=audits).delete()
        for name, value in original.items():
            setattr(realm, name, value)
        realm.plan_type = plan
        realm.save(update_fields=[*original, "plan_type"])

# ruff: noqa: INP001
"""Replay static custom emoji uploads with local storage and real queue events."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time

from check_avatar_reset import avatar_reset_environment
from check_draft_workflow import Actor, Events
from check_realm_emoji_writes import cache_environment as emoji_cache_environment
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_REALM_EMOJI_UPLOAD_CONFIG"
MAP = "realm-emoji-upload-map.conf"
ROUTES = "realm-emoji-upload-routes.conf"
BOUNDARY = "stage-three-emoji-image"
ROOT = Path(__file__).resolve().parents[2]


def upload_environment(stage: Path) -> dict[str, str]:
    avatar = avatar_reset_environment(stage)
    directory = stage / "uploads" / "avatars"
    directory.mkdir(parents=True, exist_ok=True)
    config = stage / "emoji-upload.json"
    config.write_text(
        json.dumps(
            {
                "local_root": str(directory),
                "max_file_bytes": settings.MAX_EMOJI_FILE_SIZE_MIB * 1024 * 1024,
            }
        )
    )
    return {
        CONFIG: str(config),
        "ZULIP_RUST_OWN_PROFILE_PILOT_DIR": avatar["ZULIP_RUST_OWN_PROFILE_PILOT_DIR"],
        **emoji_cache_environment(stage),
    }


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.emoji import get_emoji_file_name
    from zerver.lib.thumbnail import resize_emoji
    from zerver.lib.user_groups import get_system_user_group_by_name
    from zerver.models import RealmAuditLog, RealmEmoji
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.realm_emoji import emoji_as_emojiinfo, get_all_custom_emoji_for_realm
    from zerver.models.users import active_user_ids

    realm = admin.user.realm
    client = get_client("website")
    root = Path(json.loads(Path(environment[CONFIG]).read_text())["local_root"])
    picture = (ROOT / "static/images/test-images/avatars/example_profile_picture.png").read_bytes()
    tiny = (ROOT / "static/images/test-images/checkbox.png").read_bytes()
    images = {data: resize_emoji(data, "only-a-reference.png") for data in (picture, tiny)}
    old_permission = realm.can_add_custom_emoji_group_id
    administrators = get_system_user_group_by_name(SystemGroups.ADMINISTRATORS, realm.id)
    nobody = get_system_user_group_by_name(SystemGroups.NOBODY, realm.id)
    audience = set(active_user_ids(realm.id))
    charges = dict.fromkeys(counters, 0)
    audits: list[int] = []
    found: list[int] = []
    errors: list[dict[str, object]] = []

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request(
                "POST", admin.host, {}, "/api/v1/realm/emoji/stage-three-verify"
            )[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def permission(group_id: int) -> None:
        realm.can_add_custom_emoji_group_id = group_id
        realm.save(update_fields=["can_add_custom_emoji_group"])

    def request(
        upstream: str,
        name: str,
        data: bytes,
        *,
        actor: Actor = admin,
        web: bool = False,
        status: int = 200,
    ) -> float:
        prefix = "/json" if web else "/api/v1"
        route = f"{prefix}/realm/emoji/{name}?client=website&extra=1"
        normalized = name.replace("%20", "_")
        headers = actor.web if web else actor.basic
        before = counters[actor.id].sample()
        prior = get_all_custom_emoji_for_realm(realm.id)
        body = (
            (
                f"--{BOUNDARY}\r\n"
                'Content-Disposition: form-data; name="file"; filename="emoji.png"\r\n'
                "Content-Type: image/png\r\n\r\n"
            ).encode()
            + data
            + f"\r\n--{BOUNDARY}--\r\n".encode()
        )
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
            user_id=actor.id, client_id=client.id, query="upload_emoji", since=since, label=route
        )
        if status != 200:
            errors.append(reply)
            assert get_all_custom_emoji_for_realm(realm.id) == prior
            events.assert_empty()
            return elapsed
        assert reply == {
            "result": "success",
            "msg": "",
            "ignored_parameters_unsupported": ["extra"],
        }
        emoji = RealmEmoji.objects.get(realm=realm, name=normalized, deactivated=False)
        found.append(emoji.id)
        assert emoji.file_name == get_emoji_file_name("image/png", emoji.id)
        assert not emoji.is_animated and emoji.author_id == actor.id
        path = root / str(realm.id) / "emoji" / "images" / emoji.file_name
        resized, still = images[data]
        assert still is None and path.read_bytes() == resized
        assert path.with_suffix(".png.original").read_bytes() == data
        info = emoji_as_emojiinfo(emoji)
        current = get_all_custom_emoji_for_realm(realm.id)
        assert current == {**prior, str(emoji.id): info}
        audit = RealmAuditLog.objects.filter(
            realm=realm, event_type=AuditLogEventType.REALM_EMOJI_ADDED
        ).latest("id")
        assert audit.acting_user_id == actor.id and audit.extra_data == {"added_emoji": info}
        audits.append(audit.id)
        notice = events.next()
        assert set(notice["users"]) == audience
        assert notice["event"] == {
            "type": "realm_emoji",
            "op": "add",
            "emoji": info,
            "realm_emoji": current,
        }
        events.count += 1
        events.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str, label: str) -> float:
        permission(administrators.id)
        request(fallback, f"{label}-forbidden", tiny, actor=member, status=400)
        samples = [
            request(upstream, f"{label}-regular", picture),
            request(upstream, f"{label}%20emoji", tiny, web=True),
        ]
        request(fallback, f"{label}-regular", tiny, status=400)
        request(fallback, f"{label}-invalid", b"invalid image", status=400)
        permission(nobody.id)
        request(fallback, f"{label}-disabled", tiny, status=400)
        return median(samples)

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address, "stage-three-django")
        reference = [reply["msg"] for reply in errors]
        errors.clear()
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}", "stage-three-rust")
            assert [reply["msg"] for reply in errors] == reference
        proxy.disable_route(ROUTES)
        ready()
        permission(administrators.id)
        request(proxy.django_address, "stage-three-emoji-rollback", picture, web=True)
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} custom emoji TLS requests, {activity.count} charges and activities, "
            f"{events.count} matching PNG pairs, events and audits"
        )
        print(f"Median custom emoji upload: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        RealmAuditLog.objects.filter(id__in=audits).delete()
        for item in RealmEmoji.objects.filter(id__in=found):
            item.delete()
        permission(old_permission)

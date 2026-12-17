# ruff: noqa: INP001
"""Check encrypted test push payloads against a local mock bouncer."""

from __future__ import annotations

import json
from datetime import timedelta
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_api_key_write import cache_environment
from check_draft_workflow import Actor, Events
from check_push_test import ORG_ID, ORG_KEY, push_environment
from check_video_call_create import Provider
from django.utils.timezone import now
from nacl.encoding import Base64Encoder
from nacl.secret import SecretBox
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_E2EE_PUSH_TEST_CONFIG"
MAP = "push-e2ee-test-map.conf"
ROUTES = "push-e2ee-test-routes.conf"
PATH = "/mobile_push/e2ee/test_notification"
REMOTE = "/api/v1/remotes/push/e2ee/notify"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
KEY = b"e" * SecretBox.KEY_SIZE
RECENT = "push_notifications_recently_working_ts"


def e2ee_environment(provider: Provider, stage: Path) -> dict[str, str]:
    manifest = next(iter(cache_environment(stage).values()))
    return {
        **push_environment(provider, stage),
        CONFIG: str(stage / "e2ee-test.json"),
        "_FIXTURE_PUSH_CACHE_MANIFEST": manifest,
    }


def exercise(
    provider: Provider,
    proxy: PrivateReadProxy,
    actor: Actor,
    peer: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from base64 import b64encode

    from analytics.models import RealmCount
    from zerver.lib.devices import b64encode_token_id_int
    from zerver.models import Device, RealmAuditLog
    from zerver.models.clients import get_client
    from zerver.models.users import active_user_ids

    path = Path(environment[CONFIG])
    path.touch(mode=0o600)
    path.write_text(
        json.dumps(
            {
                "redis_url": environment["ZULIP_RUST_REDIS_URL"],
                "redis_prefix": "",
                "profile_cache_manifest": environment["_FIXTURE_PUSH_CACHE_MANIFEST"],
            }
        )
    )
    listener = {
        name: value for name, value in environment.items() if name != "_FIXTURE_PUSH_CACHE_MANIFEST"
    }
    realm = actor.user.realm
    data = RealmCount.objects.filter(realm=realm, property="mobile_pushes_sent::day")
    assert not data.exists()
    saved = (realm.push_notifications_enabled, realm.push_notifications_enabled_end_timestamp)
    audits = RealmAuditLog.objects.filter(realm=realm)
    baseline_audits = set(audits.values_list("id", flat=True))
    scope = {actor.id, peer.id}
    assert not Device.objects.filter(user_id__in=scope, push_token_id__isnull=False).exists()
    realm.push_notifications_enabled = False
    realm.push_notifications_enabled_end_timestamp = None
    realm.save(
        update_fields=["push_notifications_enabled", "push_notifications_enabled_end_timestamp"]
    )
    options = {"push_key": b"1" + KEY, "push_key_id": 55}
    phone = Device.objects.create(
        user=actor.user, push_token_kind="apns", push_token_id=-9001, **options
    )
    tablet = Device.objects.create(
        user=actor.user, push_token_kind="fcm", push_token_id=9002, **options
    )
    foreign = Device.objects.create(
        user=peer.user, push_token_kind="fcm", push_token_id=9003, **options
    )
    stages = (phone, tablet, foreign)
    client = get_client("website")
    auth = "Basic " + b64encode(f"{ORG_ID}:{ORG_KEY}".encode()).decode()
    counter = counters[actor.id]
    count = 0
    snapshots: list[object] = []
    realm_before = set(active_user_ids(realm.id))
    until = int((now() + timedelta(days=3)).timestamp())

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", actor.host, FORM, f"/api/v1{PATH}")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        *,
        selected: Device | None,
        sent: tuple[Device, ...] = (),
        web: bool = False,
        delete: tuple[int, ...] = (),
        send_status: bool = False,
        status: int = 200,
    ) -> float:
        nonlocal count
        path = f"{'/json' if web else '/api/v1'}{PATH}?client=website&extra=1"
        since = int(time())
        if sent:
            ack = {
                "delete_token_ids": [b64encode_token_id_int(token) for token in delete],
                "apple_successfully_sent_count": sum(
                    device.push_token_kind == "apns" and device.push_token_id not in delete
                    for device in sent
                ),
                "android_successfully_sent_count": sum(
                    device.push_token_kind == "fcm" and device.push_token_id not in delete
                    for device in sent
                ),
                "realm_push_status": {
                    "can_push": send_status,
                    "expected_end_timestamp": until if send_status else None,
                },
            }
            provider.replies.put((200, json.dumps(ack).encode()))
        before = counter.sample()
        start = perf_counter()
        response, reported = proxy.observe(
            "POST",
            actor.host,
            {**(actor.web if web else actor.basic), **FORM},
            path,
            body=urlencode({"device_id": str(selected.id)} if selected else {}),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], reported) == (status, upstream), (response, reported)
        counter.record_allowed(before, response, path, status=status)
        count += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="send_e2ee_test_push_notification_api",
            since=since,
            label=path,
        )
        if sent:
            endpoint, authorization, _, payload = provider.payloads.get(timeout=3)
            assert (endpoint, authorization) == (REMOTE, auth)
            assert payload["realm_uuid"] == str(realm.uuid)
            actual = {item["token_id"]: item for item in payload["push_requests"]}
            assert set(actual) == {b64encode_token_id_int(device.push_token_id) for device in sent}
            for device in sent:
                item = actual[b64encode_token_id_int(device.push_token_id)]
                encrypted = item["payload"].pop("encrypted_data")
                clear = json.loads(SecretBox(KEY).decrypt(encrypted, encoder=Base64Encoder))
                assert since <= clear.pop("time") <= int(time())
                assert clear == {
                    "realm_url": realm.url,
                    "realm_name": realm.name,
                    "type": "test",
                    "user_id": actor.id,
                }
                if device.push_token_kind == "apns":
                    assert item["http_headers"] == {"apns_priority": 10, "apns_push_type": "alert"}
                    assert item["payload"] == {
                        "push_key_id": 55,
                        "aps": {
                            "mutable-content": 1,
                            "alert": {"title": "New notification"},
                            "sound": "default",
                        },
                    }
                else:
                    assert item["fcm_priority"] == "high" and item["payload"] == {"push_key_id": 55}
        assert provider.replies.empty() and provider.payloads.empty()
        body = json.loads(response[1])
        if status == 200:
            assert body == {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
        else:
            assert body["code"] == "NO_ACTIVE_PUSH_DEVICE"
        snapshots.append(
            (
                body,
                {
                    h: response[2][h]
                    for h in ("Content-Type", "Content-Language", "Cache-Control", "Vary")
                },
            )
        )
        return elapsed

    def observe_event(expected: dict[str, object], ids: set[int]) -> None:
        packet = events.next()
        assert packet["event"] == expected and set(packet["users"]) == ids, packet
        events.count += 1

    def reset() -> None:
        Device.objects.filter(id=phone.id).update(push_token_id=-9001)
        realm.push_notifications_enabled = False
        realm.push_notifications_enabled_end_timestamp = None
        realm.save(
            update_fields=["push_notifications_enabled", "push_notifications_enabled_end_timestamp"]
        )
        data.delete()
        audits.exclude(id__in=baseline_audits).delete()
        counter.client.delete(RECENT)

    def replay(upstream: str) -> float:
        request(upstream, selected=foreign, status=400)
        events.assert_empty()
        first = request(upstream, selected=tablet, sent=(tablet,))
        assert data.get().value == 1
        events.assert_empty()
        second = request(upstream, selected=None, sent=(phone, tablet), web=True, send_status=True)
        observe_event(
            {
                "type": "realm",
                "op": "update",
                "property": "push_notifications_enabled",
                "value": True,
            },
            realm_before,
        )
        observe_event(
            {
                "type": "realm",
                "op": "update",
                "property": "push_notifications_enabled_end_timestamp",
                "value": until,
            },
            realm_before,
        )
        assert data.get().value == 3 and audits.exclude(id__in=baseline_audits).count() == 2
        assert 0 < counter.client.ttl(RECENT) <= 86400
        request(
            upstream, selected=phone, sent=(phone,), delete=(-9001,), send_status=True, status=400
        )
        observe_event(
            {"type": "device", "op": "update", "device_id": phone.id, "push_token_id": None},
            {actor.id},
        )
        assert Device.objects.get(id=phone.id).push_token_id is None and data.get().value == 3
        events.assert_empty()
        reset()
        return median((first, second))

    try:
        ready()
        django_ms = replay(proxy.django_address)
        expected, snapshots = snapshots, []
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream)
            assert snapshots == expected, (snapshots, expected)
        proxy.disable_route(ROUTES)
        ready()
        request(proxy.django_address, selected=foreign, status=400, web=True)
        counter.verify_total(count)
        assert counters[peer.id].sample().arrival is None
        events.assert_empty()
        activity.assert_empty()
        print(
            f"{proxy.requests} encrypted test push TLS requests, {activity.count} charges, {events.count} ordered events"
        )
        print(f"Median encrypted test push: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        reset()
        Device.objects.filter(id__in=[item.id for item in stages]).delete()
        realm.push_notifications_enabled, realm.push_notifications_enabled_end_timestamp = saved
        realm.save(
            update_fields=["push_notifications_enabled", "push_notifications_enabled_end_timestamp"]
        )

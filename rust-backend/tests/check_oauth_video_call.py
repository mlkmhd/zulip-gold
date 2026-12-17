# ruff: noqa: INP001
"""Exercise account OAuth video providers with synthetic tokens on loopback."""

from __future__ import annotations

import json
from datetime import datetime, timedelta
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_api_key_write import cache_environment
from check_draft_workflow import Actor, Events
from check_video_call_create import Provider
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_OAUTH_VIDEO_CALL_CONFIG"
MAP = "oauth-video-call-map.conf"
ROUTES = "oauth-video-call-routes.conf"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
TOKEN = "private-fixture-token"


def settings_for(provider: Provider) -> dict[str, str | None]:
    return {
        **provider.settings(),
        "VIDEO_GOOGLE_MEET_CLIENT_ID": "fixture-google-client",
        "VIDEO_GOOGLE_MEET_CLIENT_SECRET": "fixture-google-secret",
        "VIDEO_GOOGLE_MEET_API_URL": f"{provider.url}/google/spaces",
        "VIDEO_GOOGLE_MEET_TOKEN_URL": f"{provider.url}/google/token",
        "VIDEO_WEBEX_CLIENT_ID": "fixture-webex-client",
        "VIDEO_WEBEX_CLIENT_SECRET": "fixture-webex-secret",
        "VIDEO_WEBEX_API_URL": f"{provider.url}/webex/v1/",
        "VIDEO_ZOOM_CLIENT_ID": "fixture-zoom-client",
        "VIDEO_ZOOM_CLIENT_SECRET": "fixture-zoom-secret",
        "VIDEO_ZOOM_API_URL": provider.url,
        "VIDEO_ZOOM_OAUTH_URL": provider.url,
        "VIDEO_ZOOM_SERVER_TO_SERVER_ACCOUNT_ID": None,
    }


def oauth_environment(provider: Provider, stage: Path) -> dict[str, str]:
    path = stage / "oauth-video-call-config.json"
    path.touch(mode=0o600)
    path.write_text(
        json.dumps(
            {
                "google_meet_endpoint": f"{provider.url}/google/spaces",
                "webex_meeting_endpoint": f"{provider.url}/webex/v1/meetings",
                "webex_room_endpoint": f"{provider.url}/webex/v1/rooms",
                "zoom_meeting_endpoint": f"{provider.url}/v2/users/me/meetings",
                "zoom_server_account_configured": False,
                "profile_cache_manifest": next(iter(cache_environment(stage).values())),
            }
        )
    )
    return {CONFIG: str(path)}


def exercise(
    provider: Provider,
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.cache import cache_get, user_profile_by_id_cache_key
    from zerver.models.clients import get_client
    from zerver.models.users import get_user_profile_by_id

    client = get_client("website")
    counter = counters[admin.id]
    charges = 0
    profile = admin.user
    original = profile.third_party_api_state.copy()
    reference: list[object] = []
    endpoint = {
        "google_meet": "/google/spaces",
        "webex": "/webex/v1/meetings",
        "zoom": "/v2/users/me/meetings",
    }
    attributes = {"google_meet": "meetingUri", "webex": "webLink", "zoom": "join_url"}
    room_path = "/webex/v1/rooms"
    room_fields = {
        "title": "Webex Zulip Meeting",
        "isPublic": True,
        "description": "A Webex meeting created via the Zulip client.",
    }
    call_url = f"{provider.url}/fixture-call"

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", admin.host, FORM, "/api/v1/calls/google_meet/create")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        slug: str,
        *,
        web: bool = False,
        status: int = 200,
        missing: bool = False,
        revoked: bool = False,
        video: bool = True,
        paid_room: bool = False,
    ) -> float:
        nonlocal charges
        token = {"access_token": TOKEN, "token_type": "Bearer", "expires_at": time() + 900}
        profile.third_party_api_state = {**original, slug: None if missing else token}
        profile.save(update_fields=["third_party_api_state"])
        get_user_profile_by_id(admin.id)
        assert cache_get(user_profile_by_id_cache_key(admin.id)) is not None
        if slug == "webex" and not missing:
            provider.replies.put((200, b'{"id":"private-room"}') if paid_room else (403, b"{}"))
        if not missing:
            provider.replies.put(
                (401, b"{}")
                if revoked
                else (200, json.dumps({attributes[slug]: call_url}).encode())
            )
        path = f"{'/json' if web else '/api/v1'}/calls/{slug}/create?client=website&extra=1"
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, address = proxy.observe(
            "POST",
            admin.host,
            {**(admin.web if web else admin.basic), **FORM},
            path,
            body=urlencode({"is_video_call": json.dumps(video)} if slug == "zoom" else {}),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], address) == (status, upstream), (response, address)
        counter.record_allowed(before, response, path, status=status)
        charges += 1
        activity.expect(
            user_id=admin.id,
            client_id=client.id,
            query=f"make_{slug}_video_call",
            since=since,
            label=path,
        )
        body = json.loads(response[1])
        if not missing:
            if slug == "webex":
                assert provider.payloads.get(timeout=3) == (
                    room_path,
                    f"Bearer {TOKEN}",
                    None,
                    room_fields,
                )
            requested, header, ocs, data = provider.payloads.get(timeout=3)
            assert (requested, header, ocs) == (endpoint[slug], f"Bearer {TOKEN}", None)
            if slug == "zoom":
                assert data == {
                    "settings": {"host_video": video, "participant_video": video},
                    "default_password": True,
                }
            elif slug == "webex" and paid_room:
                assert data == {
                    "adhoc": True,
                    "roomId": "private-room",
                    "title": "Webex Ad-hoc meeting",
                }
            elif slug == "webex":
                begin = datetime.fromisoformat(data.pop("start"))
                end = datetime.fromisoformat(data.pop("end"))
                assert end - begin == timedelta(minutes=40) and abs(begin.timestamp() - since) < 3
                assert data == {
                    "scheduledType": "personalRoomMeeting",
                    "title": "Webex Personal Room Meeting",
                }
            else:
                assert data == {}
        current = type(profile).objects.get(id=admin.id).third_party_api_state
        if revoked:
            assert current[slug] is None
            assert cache_get(user_profile_by_id_cache_key(admin.id)) is None
            event = events.next()
            assert event == {
                "event": {"type": f"has_{slug}_token", "value": False},
                "users": [admin.id],
            }
            events.count += 1
        else:
            assert current[slug] == (None if missing else token)
        if status == 200:
            assert body == {
                "result": "success",
                "msg": "",
                "url": call_url,
                "ignored_parameters_unsupported": ["extra"],
            }
        else:
            assert body["code"] == "INVALID_VIDEO_CALL_PROVIDER_TOKEN"
        reference.append(
            (
                body,
                {
                    name: response[2][name]
                    for name in ("Content-Type", "Content-Language", "Vary", "Cache-Control")
                },
            )
        )
        assert provider.replies.empty() and provider.payloads.empty()
        events.assert_empty()
        return elapsed

    def replay(upstream: str) -> float:
        request(upstream, "google_meet", status=400, missing=True)
        samples = [
            request(upstream, "google_meet", web=True),
            request(upstream, "zoom", video=False),
            request(upstream, "webex", paid_room=True),
            request(upstream, "webex", web=True),
        ]
        request(upstream, "google_meet", revoked=True, status=400)
        return median(samples[1:])

    try:
        ready()
        django_ms = replay(proxy.django_address)
        expected, reference = reference, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream)
            assert reference == expected, [
                (a, b) for a, b in zip(reference, expected, strict=True) if a != b
            ]
        proxy.disable_route(ROUTES)
        ready()
        request(proxy.django_address, "zoom", web=True)
        counter.verify_total(charges)
        assert counters[member.id].sample().arrival is None
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} OAuth video TLS requests, {activity.count} charges and activities, {events.count} private token events"
        )
        print(f"Median OAuth video call: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        profile.third_party_api_state = original
        profile.save(update_fields=["third_party_api_state"])

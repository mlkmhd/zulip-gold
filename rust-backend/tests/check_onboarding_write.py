# ruff: noqa: INP001
"""Replay onboarding progress, retries and the welcome bot's scheduled video reminder."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from check_welcome_message import cache_environment as welcome_environment
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_ONBOARDING_WRITE_CONFIG"
MAP = "onboarding-write-map.conf"
ROUTES = "onboarding-write-routes.conf"
PATH = "/users/me/onboarding_steps"
NAVIGATION = "navigation_tour_video"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}


def onboarding_environment(stage: Path) -> dict[str, str]:
    from dataclasses import asdict

    from zerver.lib.onboarding_steps import ALL_ONBOARDING_STEPS

    config = stage / "onboarding-write.json"
    config.touch(mode=0o600)
    config.write_text(
        json.dumps(
            {
                "tutorial_enabled": settings.TUTORIAL_ENABLED,
                "navigation_tour_video_url": settings.NAVIGATION_TOUR_VIDEO_URL,
                "steps": [asdict(step.to_dict()) for step in ALL_ONBOARDING_STEPS],
            }
        )
    )

    return {**welcome_environment(stage), CONFIG: str(config), **preview_environment(stage)}


def preview_environment(stage: Path) -> dict[str, str]:
    from zerver.lib.upload import get_public_upload_root_url

    video_config = stage / "onboarding-video-proxy.json"
    video_config.touch(mode=0o600)
    video_config.write_text(
        json.dumps(
            {
                "static_url": settings.STATIC_URL,
                "external_uri_scheme": settings.EXTERNAL_URI_SCHEME,
                "public_upload_root": get_public_upload_root_url()
                if settings.LOCAL_UPLOADS_DIR is None
                else None,
                "camo_uri": settings.CAMO_URI,
                "camo_key": settings.CAMO_KEY,
            }
        )
    )
    return {
        "ZULIP_RUST_SCHEDULED_INLINE_IMAGE_PREVIEW": str(int(settings.INLINE_IMAGE_PREVIEW)),
        "ZULIP_RUST_SCHEDULED_VIDEO_PROXY_CONFIG": str(video_config),
    }


def exercise(
    proxy: PrivateReadProxy,
    member: Actor,
    peer: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.onboarding_steps import get_next_onboarding_step_rows
    from zerver.models import Message, OnboardingStep, ScheduledMessage
    from zerver.models.clients import get_client
    from zerver.models.recipients import Recipient
    from zerver.models.users import get_system_bot

    bot = get_system_bot(settings.WELCOME_BOT, member.user.realm_id)
    client = get_client("website")
    charges = dict.fromkeys(counters, 0)
    user_rows = OnboardingStep.objects.filter(user_id__in=counters)
    original = set(user_rows.values_list("id", flat=True))
    tasks = ScheduledMessage.objects.filter(sender=bot, realm_id=member.user.realm_id)
    original_tasks = set(tasks.values_list("id", flat=True))
    snapshots: list[object] = []
    counter = counters[member.id]
    step = "intro_recent_view_modal"
    form = {**FORM, "Accept-Language": "en"}

    def reset() -> None:
        user_rows.exclude(id__in=original).delete()
        tasks.exclude(id__in=original_tasks).delete()

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", member.host, form, f"/api/v1{PATH}")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        name: str,
        *,
        web: bool = False,
        delay: int | None = None,
        status: int = 200,
    ) -> float:
        path = f"{'/json' if web else '/api/v1'}{PATH}?client=website&extra=1"
        before = counter.sample()
        since = time()
        start = perf_counter()
        fields = {"onboarding_step": name}
        if delay is not None:
            fields["schedule_navigation_tour_video_reminder_delay"] = str(delay)
        response, observed = proxy.observe(
            "POST",
            member.host,
            {**(member.web if web else member.basic), **form},
            path,
            body=urlencode(fields),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], observed) == (status, upstream), (response, observed)
        counter.record_allowed(before, response, path, status=status)
        charges[member.id] += 1
        activity.expect(
            user_id=member.id,
            client_id=client.id,
            query="mark_onboarding_step_as_read",
            since=int(since),
            label=path,
        )
        body = json.loads(response[1])
        watched: object = None
        event: object = None
        if status == 200:
            assert body == {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
            assert user_rows.filter(user=member.user, onboarding_step=name).count() == 1
            assert not user_rows.exclude(id__in=original).filter(user=peer.user).exists()
            event = events.next()
            assert event == {
                "event": {
                    "type": "onboarding_steps",
                    "onboarding_steps": get_next_onboarding_step_rows(member.user),
                },
                "users": [member.id],
            }
            events.count += 1
            if delay is not None:
                message = (
                    tasks.exclude(id__in=original_tasks)
                    .select_related("recipient", "sending_client")
                    .get()
                )
                assert message.sender_id == bot.id and message.realm_id == member.user.realm_id
                assert message.recipient.type == Recipient.DIRECT_MESSAGE_GROUP
                assert set(
                    message.recipient.subscription_set.values_list("user_profile_id", flat=True)
                ) == {member.id, bot.id}
                assert (
                    message.subject == Message.DM_TOPIC
                    and message.sending_client.name == "Internal"
                )
                assert not any(
                    (
                        message.delivered,
                        message.failed,
                        message.has_attachment,
                        message.read_by_sender,
                    )
                )
                assert message.delivery_type == ScheduledMessage.SEND_LATER
                assert 0 <= message.scheduled_timestamp.timestamp() - since - delay < 3
                watched = (message.content, message.rendered_content)
                message.delete()
        else:
            assert body["msg"] == f"Unknown onboarding_step: {name}"
            assert not user_rows.filter(onboarding_step=name).exists()
        assert not tasks.exclude(id__in=original_tasks).exists()
        events.assert_empty()
        snapshots.append((body, event, watched))
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        samples = [request(upstream, step), request(upstream, step, web=True)]
        samples.append(request(upstream, NAVIGATION, web=True, delay=1800))
        request(fallback, "fixture_missing_step", status=400)
        reset()
        return median(samples)

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, snapshots = snapshots, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert snapshots == reference, (snapshots, reference)
        proxy.disable_route(ROUTES)
        ready()
        request(proxy.django_address, step)
        for uid, quota in counters.items():
            if uid == member.id:
                quota.verify_total(charges[uid])
            else:
                assert quota.sample().arrival is None
        activity.assert_empty()
        print(
            f"{proxy.requests} onboarding TLS requests, {activity.count} charges and activities, {events.count} private events and matching internal scheduled jobs"
        )
        print(f"Median onboarding writes: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        reset()

# ruff: noqa: INP001
"""Replay renderer requests and thumbnail effects through private nginx TLS."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from check_scheduled_message_workflow import take_thumbnail
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/messages/render"
WEB = "/json/messages/render"
MAP = "message-render-map.conf"
ROUTES = "message-render-routes.conf"


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from django.conf import settings

    from zerver.lib.emoji import emoji_codes_path
    from zerver.lib.upload import get_public_upload_root_url
    from zerver.models import Attachment, ImageAttachment, Message, ScheduledMessage
    from zerver.models.clients import get_client

    realm = admin.user.realm
    listener = {
        **environment,
        "ZULIP_RUST_MAX_MESSAGE_LENGTH": str(settings.MAX_MESSAGE_LENGTH),
        "ZULIP_RUST_SCHEDULED_REALM_URLS": json.dumps({realm.id: realm.url}),
        "ZULIP_RUST_SCHEDULED_EMOJI_CODES_FILE": str(emoji_codes_path),
        "ZULIP_RUST_SCHEDULED_INLINE_IMAGE_PREVIEW": str(int(settings.INLINE_IMAGE_PREVIEW)),
        "ZULIP_RUST_CROSS_REALM_BOT_EMAILS": json.dumps(sorted(settings.CROSS_REALM_BOT_EMAILS)),
        "ZULIP_RUST_EMOJI_URL_BASE": get_public_upload_root_url(),
    }
    image_path = f"{realm.id}/synthetic-stage-three-preview/diagram.png"
    attachment = Attachment.objects.create(
        realm=realm,
        owner=admin.user,
        path_id=image_path,
        is_realm_public=False,
        file_name="diagram.png",
        size=12,
    )
    image = ImageAttachment.objects.create(
        realm=realm,
        path_id=image_path,
        content_type="image/png",
        original_width_px=240,
        original_height_px=120,
        frames=1,
    )
    assert events.channel.queue_declare("thumbnail", durable=True).method.message_count == 0
    messages = Message.objects.count()
    jobs = ScheduledMessage.objects.count()

    def request(
        route: str,
        upstream: str,
        content: str,
        *,
        actor: Actor = admin,
        client_name: str = "website",
        populate: bool = False,
    ) -> tuple[dict[str, object], float]:
        headers = actor.basic if route == API else actor.web
        counter = counters[actor.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "POST",
            actor.host,
            {**headers, "Content-Type": "application/x-www-form-urlencoded"},
            route + "?" + urlencode({"client": client_name, "extra": "1"}),
            body=urlencode({"content": content, "populate_url_embed_data": json.dumps(populate)}),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (200, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, route)
        activity.expect(
            user_id=actor.id,
            client_id=get_client(client_name).id,
            query="render_message_backend",
            since=since,
            label=route,
        )
        reply = json.loads(response[1])
        assert reply["result"] == "success" and reply["ignored_parameters_unsupported"] == ["extra"]
        return reply, elapsed

    def replay(upstream: str, fallback: str) -> tuple[list[dict[str, object]], float]:
        reply_link = '[علی | source](#narrow/dm/1/near/3 "zulip-message-reply")'
        hashed = "[عکس](/user_uploads/" + image_path + ")"
        replies = [
            request(API, upstream, "سلام **دنیا**! :rocket: `<&>`")[0],
            request(
                WEB, upstream, "First\n~~~quote\nBefore\n```text\nx < y\n```\nAfter\n~~~\nLast"
            )[0],
            request(API, upstream, reply_link, actor=member, client_name="ZulipFlutter")[0],
            request(WEB, upstream, reply_link)[0],
            request(WEB, upstream, hashed)[0],
            request(API, fallback, "Populate the preview cache", populate=True)[0],
            request(WEB, fallback, "**A** <span>inline HTML</span>")[0],
            request(API, upstream, "")[0],
        ]
        assert "علی · source" in str(replies[2]["rendered"])
        assert 'class="message-reply-sender"' in str(replies[3]["rendered"])
        wait_until(lambda: take_thumbnail(events, image.id, image_path))
        assert not take_thumbnail(events, image.id, image_path)
        timings = [
            request(API, upstream, f"Sample {i}: **status** and :rocket:")[1] for i in range(6)
        ]
        assert Message.objects.count() == messages
        assert ScheduledMessage.objects.count() == jobs
        events.assert_empty()
        return replies, median(timings[2:])

    def ready(upstream: str) -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            response, peer = proxy.observe(
                "POST",
                admin.host,
                {"Content-Type": "application/x-www-form-urlencoded"},
                API,
                body=urlencode({"content": "Probe"}),
            )
            consecutive = consecutive + 1 if (response[0], peer) == (401, upstream) else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    try:
        ready(proxy.django_address)
        expected, django_ms = replay(proxy.django_address, proxy.django_address)
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            actual, rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert actual == expected

        before = counters[admin.id].sample()
        assert proxy.request("POST", admin.host, admin.basic, API)[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        consecutive = 0

        def restored() -> bool:
            nonlocal consecutive
            available = all(
                proxy.request("POST", admin.host, {}, path)[0] in {401, 403} for path in (API, WEB)
            )
            consecutive = consecutive + 1 if available else 0
            return consecutive >= 3

        wait_until(restored, timeout=30)
        request(WEB, proxy.django_address, "Restored **preview**")
        counters[admin.id].verify_total(27)
        counters[member.id].verify_total(2)
        events.assert_empty()
        activity.assert_empty()
        print(
            f"{proxy.requests} preview TLS requests, {activity.count} quota charges and activities, "
            "two thumbnail jobs"
        )
        print(
            f"Median render POST over four warmed samples: Django {django_ms:.2f} ms, "
            f"Rust {rust_ms:.2f} ms"
        )
    finally:
        image.delete()
        attachment.delete()

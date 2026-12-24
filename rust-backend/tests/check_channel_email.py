# ruff: noqa: INP001
"""Compare channel email addresses and their stored tokens over private TLS."""

from __future__ import annotations

import json
import re
from pathlib import Path
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING

from check_draft_workflow import Actor, Events
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import Stream

API = "/api/v1"
WEB = "/json"
MAP = "channel-email-map.conf"
ROUTES = "channel-email-routes.conf"
CONFIG = "ZULIP_RUST_CHANNEL_EMAIL_GATEWAY"
EMAIL_PATTERN = "%s@channel-mail.example.invalid"


def email_environment(stage: Path) -> dict[str, str]:
    return {CONFIG: json.dumps({"pattern": EMAIL_PATTERN, "gateway": settings.EMAIL_GATEWAY_BOT})}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.create_user import create_user
    from zerver.lib.streams import create_stream_if_needed
    from zerver.models import (
        ChannelEmailAddress,
        NamedUserGroup,
        Recipient,
        Subscription,
        UserProfile,
    )
    from zerver.models.clients import get_client
    from zerver.models.users import get_system_bot

    realm = member.user.realm
    gateway = get_system_bot(settings.EMAIL_GATEWAY_BOT, realm.id)
    nobody = NamedUserGroup.objects.get(realm=realm, name="role:nobody", is_system_group=True)
    client = get_client("website")
    counter = counters[member.id]
    channels: list[Stream] = []
    bots: list[UserProfile] = []
    bodies: list[dict[str, object]] = []
    listener = {
        name: value for name, value in environment.items() if name != "ZULIP_RUST_WEB_POST_SCHEME"
    }

    def channel(
        name: str, *, active_subscription: bool = True, posting: bool = True, private: bool = True
    ) -> Stream:
        row, created = create_stream_if_needed(
            realm,
            name,
            invite_only=private,
            history_public_to_subscribers=not private,
            can_subscribe_group=nobody,
            can_add_subscribers_group=nobody,
            **({} if posting else {"can_send_message_group": nobody}),
        )
        assert created
        channels.append(row)
        if active_subscription:
            Subscription.objects.create(
                user_profile=member.user,
                recipient_id=row.recipient_id,
                active=True,
                is_user_active=True,
            )
        return row

    def path(base: str, target: Stream) -> str:
        return f"{base}/streams/{target.id}/email_address"

    def ready(target: Stream) -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            response = proxy.request("GET", member.host, {}, path(API, target))
            consecutive = consecutive + 1 if response[0] == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        base: str,
        target: Stream,
        upstream: str,
        *,
        sender_id: int | None = None,
        slug: str = "",
        status: int = 200,
        method: str = "GET",
    ) -> float:
        url = f"{path(base, target)}?client=website&extra=1"
        if sender_id is not None:
            url += f"&sender_id={sender_id}"
        headers = member.basic if base == API else member.web
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        response, peer = proxy.observe(method, member.host, headers, url)
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, url)
        counter.record_allowed(before, response, url, status=status)
        activity.expect(
            user_id=member.id,
            client_id=client.id,
            query="get_stream_email_address",
            since=since,
            label=url,
        )
        if status != 200:
            bodies.append(json.loads(response[1]))
            assert not ChannelEmailAddress.objects.filter(
                channel=target, creator=member.user, sender_id=sender_id or gateway.id
            ).exists()
            return elapsed
        row = ChannelEmailAddress.objects.get(
            channel=target, creator=member.user, sender_id=sender_id or gateway.id
        )
        assert row.realm_id == realm.id
        assert re.fullmatch(r"[0-9a-f]{32}", row.email_token) is not None
        assert "no-store" in (response[2]["Cache-Control"] or "")
        if method == "HEAD":
            assert response[1] == b""
            return elapsed
        body = json.loads(response[1])
        token = f"{slug}{row.email_token}.show-sender"
        assert body.pop("email") == EMAIL_PATTERN.replace("%s", token)
        assert body == {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}
        bodies.append(body)
        return elapsed

    try:
        regular = channel("Weekly & notes")
        punctuation = channel("_Other email notes")
        inaccessible = channel("Restricted email notes", active_subscription=False)
        blocked = channel("Posting blocked email notes", posting=False)
        accented = channel("گفت‌وگو")
        public = channel("Public email notes", active_subscription=False, private=False)
        bots.extend(
            create_user(
                email=f"stage-three-email-bot-{owner.id}@example.invalid",
                password=None,
                realm=realm,
                full_name="Stage three email bot",
                bot_type=UserProfile.DEFAULT_BOT,
                bot_owner=owner,
            )
            for owner in (member.user, admin.user)
        )

        def replay(upstream: str, fallback: str) -> float:
            request(API, regular, upstream, slug="weekly-notes.")
            rows = ChannelEmailAddress.objects.filter(channel=regular, creator=member.user)
            row_id = rows.get(sender=gateway).id
            request(WEB, regular, upstream, sender_id=gateway.id, slug="weekly-notes.")
            assert rows.get(sender=gateway).id == row_id
            request(API, punctuation, upstream, sender_id=member.id, method="HEAD")
            request(WEB, punctuation, upstream, sender_id=member.id)
            request(WEB, inaccessible, fallback, status=400)
            request(API, blocked, fallback, status=400)
            request(API, accented, fallback)
            request(WEB, public, upstream, slug="public-email-notes.")
            request(API, regular, upstream, sender_id=bots[0].id, slug="weekly-notes.")
            request(API, regular, fallback, sender_id=bots[1].id, status=400)
            role = member.user.role
            member.user.role = UserProfile.ROLE_GUEST
            member.user.save(update_fields=["role"])
            try:
                request(WEB, regular, upstream, slug="weekly-notes.")
            finally:
                member.user.role = role
                member.user.save(update_fields=["role"])
            rows.filter(id=row_id).update(deactivated=True)
            request(WEB, regular, upstream, slug="weekly-notes.")
            assert rows.get(sender=gateway).id == row_id and rows.get(id=row_id).deactivated
            return median(request(API, regular, upstream, slug="weekly-notes.") for _ in range(4))

        ready(regular)
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, bodies = bodies, []
        ChannelEmailAddress.objects.filter(channel__in=channels).delete()
        with rust_http_service(listener) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(regular)
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert bodies == reference
        before = counter.sample()
        assert proxy.request("GET", member.host, member.basic, path(API, regular))[0] == 502
        assert counter.sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready(regular)
        request(WEB, regular, proxy.django_address, slug="weekly-notes.")
        counter.verify_total(33)
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} channel email TLS requests, {activity.count} quota charges and activities"
        )
        print(f"Median channel email GET: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        ChannelEmailAddress.objects.filter(channel__in=channels).delete()
        for target in channels:
            recipient = target.recipient_id
            target.delete()
            Recipient.objects.filter(id=recipient).delete()
        UserProfile.objects.filter(id__in=[bot.id for bot in bots]).delete()

# ruff: noqa: INP001
"""Rehearse compose and edit typing over both private TLS aliases."""

from __future__ import annotations

import json
from datetime import timedelta
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1"
WEB = "/json"
MAP = "typing-write-map.conf"
ROUTES = "typing-write-routes.conf"
CHANNEL_LIMIT = 2


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from django.utils.timezone import now as timezone_now

    from zerver.lib.streams import create_stream_if_needed
    from zerver.models import (
        Message,
        NamedUserGroup,
        Recipient,
        Subscription,
        UserMessage,
        UserProfile,
    )
    from zerver.models.clients import get_client
    from zerver.models.recipients import (
        get_direct_message_group,
        get_or_create_direct_message_group,
    )

    realm = admin.user.realm
    original_editing = realm.allow_message_editing, realm.message_content_edit_limit_seconds
    typing_fields = [
        "receives_typing_notifications",
        "send_private_typing_notifications",
        "send_stream_typing_notifications",
        "long_term_idle",
    ]
    original_users = {
        person.id: {field: getattr(person.user, field) for field in typing_fields}
        for person in (admin, member)
    }
    original_group = get_direct_message_group([admin.id, member.id])
    direct_group = get_or_create_direct_message_group([admin.id, member.id])
    nobody = NamedUserGroup.objects.get(realm=realm, name="role:nobody", is_system_group=True)
    public, _ = create_stream_if_needed(realm, "Stage three typing public")
    restricted, _ = create_stream_if_needed(
        realm,
        "Stage three typing private",
        invite_only=True,
        history_public_to_subscribers=False,
        can_subscribe_group=nobody,
        can_add_subscribers_group=nobody,
    )
    Subscription.objects.bulk_create(
        [
            Subscription(
                user_profile=person.user,
                recipient_id=recipient_id,
                active=True,
                is_user_active=True,
            )
            for person, recipient_id in (
                (admin, public.recipient_id),
                (member, public.recipient_id),
                (admin, restricted.recipient_id),
            )
        ]
    )
    client = get_client("website")
    extra_viewer = (
        UserProfile.objects.filter(realm=realm, is_active=True, is_bot=False)
        .exclude(id__in=[admin.id, member.id])
        .order_by("id")
        .first()
    )
    assert extra_viewer is not None
    now = timezone_now()

    def message(recipient: int | None, channel: bool, ago: int) -> Message:
        assert recipient is not None
        return Message.objects.create(
            sender=admin.user,
            realm=realm,
            recipient_id=recipient,
            is_channel_message=channel,
            subject="Proof topic" if channel else "",
            content="Unmodified typing proof",
            rendered_content="<p>Unmodified typing proof</p>",
            date_sent=now - timedelta(seconds=ago),
            sending_client=client,
        )

    channel_post = message(public.recipient_id, True, 0)
    old_post = message(public.recipient_id, True, 86400)
    private_post = message(restricted.recipient_id, True, 0)
    dm = message(direct_group.recipient_id, False, 0)
    UserMessage.objects.create(user_profile=admin.user, message=private_post, flags=1)
    for person in (admin, member):
        UserMessage.objects.create(user_profile=person.user, message=dm, flags=1)
    baseline = Message.objects.filter(id__in=[channel_post.id, old_post.id, private_post.id, dm.id])
    original_messages = list(baseline.order_by("id").values())
    base_replies: list[dict[str, object]] = []
    people = {
        person.id: {"user_id": person.id, "email": person.user.email} for person in (admin, member)
    }

    def update(person: Actor, **changes: bool) -> None:
        for field, value in changes.items():
            setattr(person.user, field, value)
        person.user.save(update_fields=list(changes))

    def request(
        path: str,
        upstream: str,
        *,
        person: Actor = admin,
        message_id: int | None = None,
        parameters: dict[str, str] | None = None,
        status: int = 200,
    ) -> float:
        url = f"{path}/typing" if message_id is None else f"{path}/messages/{message_id}/typing"
        auth = person.basic if path == API else person.web
        counter = counters[person.id]
        before = counter.sample()
        since = int(time())
        begin = perf_counter()
        response, peer = proxy.observe(
            "POST",
            person.host,
            {**auth, "Content-Type": "application/x-www-form-urlencoded"},
            url + "?client=website&extra=1",
            body=urlencode({"op": "start", **(parameters or {})}),
        )
        elapsed = (perf_counter() - begin) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, url, status=status)
        activity.expect(
            user_id=person.id,
            client_id=client.id,
            query="send_notification_backend"
            if message_id is None
            else "send_message_edit_notification_backend",
            since=since,
            label=url,
        )
        reply = json.loads(response[1])
        base_replies.append(reply)
        if status == 200:
            assert reply == {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
        return elapsed

    def notice(users: list[int], event: dict[str, object], *, ordered: bool = True) -> None:
        actual = events.next()
        assert actual["event"] == event, actual["event"]
        if ordered:
            assert actual["users"] == users, actual["users"]
        else:
            assert sorted(actual["users"]) == sorted(users), actual["users"]
        events.count += 1

    def ready() -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            available = all(
                proxy.request(
                    "POST",
                    admin.host,
                    {"Content-Type": "application/x-www-form-urlencoded"},
                    f"{path}/typing",
                    body="op=start",
                )[0]
                in {401, 403}
                for path in (API, WEB)
            )
            consecutive = consecutive + 1 if available else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        update(
            admin,
            receives_typing_notifications=True,
            send_private_typing_notifications=True,
            send_stream_typing_notifications=True,
            long_term_idle=False,
        )
        update(member, receives_typing_notifications=True, long_term_idle=True)
        direct = {"to": json.dumps([member.id, member.id])}
        direct_event = {
            "type": "typing",
            "op": "start",
            "message_type": "direct",
            "sender": people[admin.id],
            "recipients": [people[member.id], people[member.id], people[admin.id]],
        }
        request(API, upstream, parameters=direct)
        notice([member.id, member.id, admin.id], direct_event)
        update(member, receives_typing_notifications=False)
        request(WEB, upstream, parameters={**direct, "op": "stop"})
        notice([admin.id], {**direct_event, "op": "stop"})
        update(admin, receives_typing_notifications=False)
        request(API, upstream, parameters=direct)
        notice([], direct_event)
        update(admin, receives_typing_notifications=True)
        update(member, receives_typing_notifications=True)

        channel = {"type": "channel", "stream_id": str(public.id), "subject": " (no topic) "}
        request(WEB, upstream, parameters=channel)
        notice(
            [admin.id],
            {
                "type": "typing",
                "op": "start",
                "message_type": "stream",
                "sender": people[admin.id],
                "stream_id": public.id,
                "topic": "",
            },
            ordered=False,
        )
        request(API, upstream, message_id=channel_post.id)
        notice(
            [admin.id],
            {
                "type": "typing_edit_message",
                "op": "start",
                "sender_id": admin.id,
                "message_id": channel_post.id,
                "recipient": {"type": "channel", "channel_id": public.id, "topic": "Proof topic"},
            },
        )
        request(WEB, upstream, message_id=dm.id, parameters={"op": "stop"})
        direct_ids = sorted([admin.id, member.id])
        notice(
            direct_ids,
            {
                "type": "typing_edit_message",
                "op": "stop",
                "sender_id": admin.id,
                "message_id": dm.id,
                "recipient": {"type": "direct", "user_ids": direct_ids},
            },
        )
        extra_subscription = Subscription.objects.create(
            user_profile=extra_viewer,
            recipient_id=public.recipient_id,
            active=True,
            is_user_active=True,
        )
        try:
            request(WEB, upstream, parameters=channel)
            request(API, upstream, message_id=channel_post.id)
            events.assert_empty()
        finally:
            extra_subscription.delete()
        request(API, fallback, message_id=private_post.id, person=member, status=400)
        request(WEB, fallback, message_id=channel_post.id, person=member, status=400)
        request(API, fallback, message_id=old_post.id, status=400)
        request(WEB, fallback, parameters={"to": "[-1]"}, status=400)
        update(admin, send_stream_typing_notifications=False)
        request(WEB, fallback, parameters=channel, status=400)
        update(admin, send_stream_typing_notifications=True)
        timings = [request(API, upstream, parameters=direct) for _ in range(6)]
        for _ in timings:
            notice([member.id, member.id, admin.id], direct_event)
        events.assert_empty()
        assert list(baseline.order_by("id").values()) == original_messages
        return median(timings[2:])

    try:
        realm.allow_message_editing = True
        realm.message_content_edit_limit_seconds = 3600
        realm.save(update_fields=["allow_message_editing", "message_content_edit_limit_seconds"])
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        django_replies, base_replies = base_replies, []
        with rust_http_service(
            {
                **environment,
                "ZULIP_RUST_TYPING_CHANNEL_LIMIT": str(CHANNEL_LIMIT),
            }
        ) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert base_replies == django_replies
        before = counters[admin.id].sample()
        assert proxy.request("POST", admin.host, admin.basic, f"{API}/typing")[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        request(API, proxy.django_address, parameters={"to": "[]"}, status=400)
        events.assert_empty()
        activity.assert_empty()
        counters[admin.id].verify_total(35)
        counters[member.id].verify_total(4)
        assert events.count == 24
        print(
            f"{proxy.requests} typing TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered typing events"
        )
        print(
            f"Median typing POST over four warmed samples: Django {django_ms:.2f} ms, "
            f"Rust {rust_ms:.2f} ms"
        )
    finally:
        realm.allow_message_editing, realm.message_content_edit_limit_seconds = original_editing
        realm.save(update_fields=["allow_message_editing", "message_content_edit_limit_seconds"])
        for person in (admin, member):
            update(person, **original_users[person.id])
        baseline.delete()
        recipient_ids = [public.recipient_id, restricted.recipient_id]
        public.delete()
        restricted.delete()
        if original_group is None:
            recipient_ids.append(direct_group.recipient_id)
            direct_group.delete()
        Recipient.objects.filter(id__in=recipient_ids).delete()

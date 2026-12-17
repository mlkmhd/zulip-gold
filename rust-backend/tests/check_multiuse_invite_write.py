# ruff: noqa: INP001
"""Compare multiuse invitation link creation and realm notifications over TLS."""

from __future__ import annotations

import json
import re
from datetime import timedelta
from pathlib import Path
from statistics import median
from time import perf_counter, time
from typing import cast
from urllib.parse import urlencode, urlsplit

from check_draft_workflow import Actor, Events
from django.conf import settings
from django.core.management import call_command
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/invites/multiuse"
WEB = "/json/invites/multiuse"
MAP = "multiuse-invite-write-map.conf"
ROUTES = "multiuse-invite-write-routes.conf"
CONFIG = "ZULIP_RUST_MULTIUSE_INVITE_DEFAULT_MINUTES"
DEFAULT_MINUTES = settings.INVITATION_LINK_VALIDITY_DAYS * 24 * 60
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
OK = {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}


def policy_environment(stage: Path) -> dict[str, str]:
    policy = stage / "multiuse-invite-policy.json"
    call_command("export_rust_public_settings", policy)
    return {"ZULIP_RUST_INVITATION_READ_POLICY": str(policy), CONFIG: str(DEFAULT_MINUTES)}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from django.contrib.contenttypes.models import ContentType

    from confirmation.models import Confirmation
    from zerver.actions.user_groups import create_user_group_in_database
    from zerver.lib.streams import create_stream_if_needed
    from zerver.lib.user_groups import get_system_user_group_by_name
    from zerver.models import (
        DefaultStream,
        MultiuseInvite,
        NamedUserGroup,
        RealmAuditLog,
        Recipient,
        Stream,
        Subscription,
    )
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups

    realm = admin.user.realm
    client = get_client("website")
    recipients = set(realm.get_admin_users_and_bots().values_list("id", flat=True))
    admins = get_system_user_group_by_name(SystemGroups.ADMINISTRATORS, realm.id)
    members = get_system_user_group_by_name(SystemGroups.MEMBERS, realm.id)
    initial_permission = realm.create_multiuse_invite_group_id
    nobody = get_system_user_group_by_name(SystemGroups.NOBODY, realm.id)
    original_subscribe = realm.can_add_subscribers_group_id
    channels: list[Stream] = []
    groups: list[NamedUserGroup] = []

    def channel(name: str, *, private: bool = False, can_add: NamedUserGroup = nobody) -> Stream:
        row, created = create_stream_if_needed(
            realm,
            name,
            invite_only=private,
            history_public_to_subscribers=not private,
            can_subscribe_group=nobody,
            can_add_subscribers_group=can_add,
        )
        assert created
        channels.append(row)
        return row

    def group(name: str, can_add: NamedUserGroup) -> NamedUserGroup:
        row = create_user_group_in_database(
            name,
            [],
            realm,
            acting_user=admin.user,
            group_settings_map={"can_add_members_group": can_add, "can_manage_group": nobody},
        )
        groups.append(row)
        return row

    invite_content_type = ContentType.objects.get_for_model(MultiuseInvite)
    rows = MultiuseInvite.objects.filter(realm=realm, referred_by_id__in=[admin.id, member.id])
    baseline = rows.order_by("-id").values_list("id", flat=True).first() or 0
    rows = rows.filter(id__gt=baseline)
    confirmations = Confirmation.objects.filter(
        realm=realm, type=Confirmation.MULTIUSE_INVITE, content_type=invite_content_type
    )
    replies: list[dict[str, object]] = []
    counts = dict.fromkeys(counters, 0)
    issued: set[str] = set()

    def permission(group: NamedUserGroup) -> None:
        realm.create_multiuse_invite_group = group
        realm.save(update_fields=["create_multiuse_invite_group"])

    def request(
        route: str,
        upstream: str,
        fields: dict[str, str],
        *,
        actor: Actor = admin,
        status: int = 200,
    ) -> tuple[dict[str, object], float]:
        counter = counters[actor.id]
        headers = actor.basic if route == API else actor.web
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        response, peer = proxy.observe(
            "POST",
            actor.host,
            {**headers, **FORM},
            f"{route}?client=website&extra=1",
            body=urlencode(fields),
        )
        elapsed = (perf_counter() - started) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer)
        counter.record_allowed(before, response, route, status=status)
        counts[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="generate_multiuse_invite_backend",
            since=since,
            label=route,
        )
        if status == 200:
            assert "no-store" in (response[2]["Cache-Control"] or "")
        return json.loads(response[1]), elapsed

    def create(
        route: str,
        upstream: str,
        fields: dict[str, str],
        *,
        actor: Actor = admin,
        minutes: int | None = DEFAULT_MINUTES,
        role: int = 400,
        include_defaults: bool = False,
        welcome_text: str | None = None,
        stream_ids: tuple[int, ...] = (),
        group_ids: tuple[int, ...] = (),
    ) -> float:
        count = rows.count()
        body, elapsed = request(route, upstream, fields, actor=actor)
        link = cast(str, body.pop("invite_link"))
        parsed = urlsplit(link)
        match = re.fullmatch(r"/join/([a-z2-7]{24})/", parsed.path)
        assert match is not None
        key = match[1]
        assert key not in issued
        issued.add(key)
        assert link == f"{realm.url}/join/{key}/"
        assert body == OK
        replies.append(body)
        assert rows.count() == count + 1
        confirmation = confirmations.get(confirmation_key=key)
        invite = rows.get(id=confirmation.object_id)
        assert invite.status == 0 and invite.referred_by_id == actor.id
        assert (
            invite.invited_as == role
            and invite.include_realm_default_subscriptions == include_defaults
        )
        assert invite.welcome_message_custom_text == welcome_text
        assert set(invite.streams.values_list("id", flat=True)) == set(stream_ids)
        assert set(invite.groups.values_list("id", flat=True)) == set(group_ids)
        if minutes is None:
            assert confirmation.expiry_date is None
        else:
            assert confirmation.expiry_date == confirmation.date_sent + timedelta(minutes=minutes)
        notice = events.next()
        assert set(notice["users"]) == (recipients | {actor.id})
        assert notice["event"] == {"type": "invites_changed"}
        events.count += 1
        events.assert_empty()
        return elapsed

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", admin.host, FORM, API, body="")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        permission(admins)
        create(API, upstream, {})
        create(
            WEB,
            upstream,
            {"invite_expires_in_minutes": "null", "invite_as": "600"},
            minutes=None,
            role=600,
        )
        create(
            API,
            upstream,
            {
                "invite_expires_in_minutes": "45",
                "invite_as": "300",
                "include_realm_default_subscriptions": "true",
                "welcome_message_custom_text": "خوش آمدید",
                "stream_ids": "[]",
                "group_ids": "[]",
            },
            minutes=45,
            role=300,
            include_defaults=True,
            welcome_text="خوش آمدید",
        )
        create(
            API,
            upstream,
            {"stream_ids": json.dumps([public.id, private.id, private.id])},
            stream_ids=(public.id, private.id),
        )
        count = rows.count()
        for fields, who in (
            ({}, member),
            ({"invite_as": "100"}, admin),
            ({"stream_ids": "[9000000000]"}, admin),
            ({"stream_ids": json.dumps([hidden.id])}, admin),
        ):
            reply, _ = request(API, fallback, fields, actor=who, status=400)
            replies.append(reply)
        assert rows.count() == count
        events.assert_empty()
        permission(members)
        create(
            WEB,
            upstream,
            {
                "stream_ids": json.dumps([default.id, through_group.id]),
                "group_ids": json.dumps([allowed_group.id, allowed_group.id]),
            },
            actor=member,
            stream_ids=(default.id, through_group.id),
            group_ids=(allowed_group.id,),
        )
        for denied in (
            {"stream_ids": json.dumps([public.id])},
            {"group_ids": json.dumps([blocked_group.id])},
        ):
            reply, _ = request(API, fallback, denied, actor=member, status=400)
            replies.append(reply)
        events.assert_empty()
        create(WEB, upstream, {"invite_expires_in_minutes": "-1"}, minutes=-1, actor=member)
        reply, _ = request(
            WEB,
            fallback,
            {"welcome_message_custom_text": "Not authorized"},
            actor=member,
            status=400,
        )
        replies.append(reply)
        events.assert_empty()
        return median(create(API, upstream, {}) for _ in range(4))

    try:
        realm.can_add_subscribers_group = nobody
        realm.save(update_fields=["can_add_subscribers_group"])
        public = channel("Stage three invite public")
        default = channel("Stage three invite default")
        DefaultStream.objects.create(realm=realm, stream=default)
        private = channel("Stage three invite private", private=True)
        Subscription.objects.create(
            user_profile=admin.user,
            recipient_id=private.recipient_id,
            active=True,
            is_user_active=True,
        )
        hidden = channel("Stage three invite hidden", private=True)
        through_group = channel("Stage three invite group access", private=True, can_add=members)
        allowed_group = group("Stage three invite allowed", members)
        blocked_group = group("Stage three invite blocked", nobody)
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, replies = replies, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert replies == reference
        before = counters[admin.id].sample()
        assert proxy.request("POST", admin.host, {**admin.basic, **FORM}, API, body="")[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        create(WEB, proxy.django_address, {})
        for user_id, counter in counters.items():
            counter.verify_total(counts[user_id])
        activity.assert_empty()
        print(
            f"{proxy.requests} multiuse invite TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered invitation events"
        )
        print(f"Median invite creation: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        realm.create_multiuse_invite_group_id = initial_permission
        realm.can_add_subscribers_group_id = original_subscribe
        realm.save(update_fields=["create_multiuse_invite_group", "can_add_subscribers_group"])
        confirmations.filter(object_id__in=rows.values("id")).delete()
        rows.delete()
        for row in channels:
            recipient = row.recipient_id
            row.delete()
            Recipient.objects.filter(id=recipient).delete()
        RealmAuditLog.objects.filter(modified_user_group__in=groups).delete()
        for row in groups:
            row.delete()

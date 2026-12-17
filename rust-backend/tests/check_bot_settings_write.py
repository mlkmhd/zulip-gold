# ruff: noqa: INP001
"""Compare bot default settings, including the audience of each update."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_avatar_reset import avatar_reset_environment
from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_BOT_SETTINGS_CACHE_MANIFEST"
MAP = "bot-settings-write-map.conf"
ROUTES = "bot-settings-write-routes.conf"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}


def settings_environment(stage: Path) -> dict[str, str]:
    avatar = avatar_reset_environment(stage)
    return {
        CONFIG: avatar["ZULIP_RUST_AVATAR_RESET_CACHE_MANIFEST"],
        "ZULIP_RUST_OWN_PROFILE_PILOT_DIR": avatar["ZULIP_RUST_OWN_PROFILE_PILOT_DIR"],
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
    from zerver.lib.avatar import avatar_url
    from zerver.lib.cache import cache_get, user_profile_by_id_cache_key
    from zerver.lib.create_user import create_user
    from zerver.lib.streams import create_stream_if_needed
    from zerver.models import RealmAuditLog, Recipient, Stream, Subscription, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.users import get_user_profile_by_id

    realm = admin.user.realm
    client = get_client("website")
    bot = create_user(
        email="stage-three-settings-bot@example.invalid",
        password=None,
        realm=realm,
        full_name="Stage Three Settings Bot",
        bot_type=UserProfile.DEFAULT_BOT,
        bot_owner=member.user,
        avatar_source=UserProfile.AVATAR_FROM_GRAVATAR,
    )
    public = Stream.objects.filter(realm=realm, invite_only=False, deactivated=False).first()
    assert public is not None
    private_channel, created = create_stream_if_needed(
        realm,
        "Stage Three Bot Settings Private",
        invite_only=True,
    )
    assert created
    private_recipient_id = private_channel.recipient_id
    Subscription.objects.create(
        user_profile=member.user, recipient_id=private_recipient_id, is_user_active=True
    )
    charges = dict.fromkeys(counters, 0)
    audits: list[int] = []
    errors: list[dict[str, object]] = []
    fields = {
        "default_sending_stream": AuditLogEventType.USER_DEFAULT_SENDING_STREAM_CHANGED,
        "default_events_register_stream": AuditLogEventType.USER_DEFAULT_REGISTER_STREAM_CHANGED,
        "default_all_public_streams": AuditLogEventType.USER_DEFAULT_ALL_PUBLIC_STREAMS_CHANGED,
    }
    recipient_ids = {user.id for user in realm.get_human_admin_users()} | {member.id}
    cache_key = user_profile_by_id_cache_key(bot.id)

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("PATCH", admin.host, FORM, f"/api/v1/bots/{bot.id}")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        actor: Actor,
        settings: dict[str, str],
        *,
        web: bool = False,
        status: int = 200,
    ) -> float:
        base = "/json" if web else "/api/v1"
        route = f"{base}/bots/{bot.id}?client=website"
        headers = actor.web if web else actor.basic
        counter = counters[actor.id]
        before = counter.sample()
        cached = get_user_profile_by_id(bot.id)
        assert cache_get(cache_key) is not None
        old_values = [
            cached.default_sending_stream,
            cached.default_events_register_stream,
            cached.default_all_public_streams,
        ]
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "PATCH",
            actor.host,
            {**headers, **FORM},
            route,
            body=urlencode(settings),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1], route)
        body = json.loads(response[1])
        counter.record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="patch_bot_backend",
            since=since,
            label=route,
        )
        if status != 200:
            errors.append(body)
            events.assert_empty()
            return elapsed
        if settings:
            assert cache_get(cache_key) is None
        bot.refresh_from_db()
        assert body == {
            "result": "success",
            "msg": "",
            "full_name": bot.full_name,
            "avatar_url": avatar_url(bot),
            "service_interface": 1,
            "service_payload_url": None,
            "config_data": None,
            "default_sending_stream": bot.default_sending_stream.name
            if bot.default_sending_stream
            else None,
            "default_events_register_stream": bot.default_events_register_stream.name
            if bot.default_events_register_stream
            else None,
            "default_all_public_streams": bot.default_all_public_streams,
            "bot_owner": member.user.email,
        }, body
        sending, registering = old_values[:2]
        for index, (field, audit_type) in enumerate(fields.items()):
            if field not in settings:
                continue
            previous = old_values[index]
            value = getattr(bot, field)
            if field == "default_sending_stream":
                sending = value
            elif field == "default_events_register_stream":
                registering = value
            audit = RealmAuditLog.objects.filter(
                realm=realm, modified_user=bot, event_type=audit_type
            ).latest("id")
            assert audit.acting_user_id == actor.id
            assert audit.extra_data == {
                "1": previous.id if isinstance(previous, Stream) else previous,
                "2": value.id if isinstance(value, Stream) else value,
            }
            audits.append(audit.id)
            notice = events.next()
            audience = (
                {member.id}
                if any(channel and channel.invite_only for channel in (sending, registering))
                else recipient_ids
            )
            assert set(notice["users"]) == audience
            assert notice["event"] == {
                "type": "realm_bot",
                "op": "update",
                "bot": {
                    "user_id": bot.id,
                    field: value.name if isinstance(value, Stream) else value,
                },
            }
            events.count += 1
        events.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        samples = [
            request(
                upstream,
                member,
                {"default_sending_stream": public.name, "default_all_public_streams": "true"},
            ),
            request(
                upstream,
                admin,
                {
                    "default_events_register_stream": public.name,
                    "default_all_public_streams": "true",
                },
                web=True,
            ),
        ]
        samples.append(
            request(upstream, member, {"default_sending_stream": private_channel.name}, web=True)
        )
        samples.append(
            request(
                upstream,
                member,
                {
                    "default_sending_stream": "",
                    "default_events_register_stream": "",
                    "default_all_public_streams": "false",
                },
            )
        )
        request(
            fallback,
            member,
            {"default_sending_stream": "Nonexistent Stage Three Channel"},
            status=400,
        )
        request(upstream, member, {}, web=True)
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
        request(proxy.django_address, member, {"default_all_public_streams": "true"}, web=True)
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} bot settings TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered bot events and audits"
        )
        print(f"Median bot settings update: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        RealmAuditLog.objects.filter(id__in=audits).delete()
        bot.delete()
        private_channel.delete()
        Recipient.objects.filter(id=private_recipient_id).delete()

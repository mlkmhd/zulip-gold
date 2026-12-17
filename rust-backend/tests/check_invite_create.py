# ruff: noqa: INP001
"""Compare first-time email invitations without running any mail consumer."""

from __future__ import annotations

import json
from datetime import timedelta
from email.utils import parseaddr, parsedate_to_datetime
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from check_invite_resend import CONFIG, FORM, QUEUE
from check_invite_resend import policy_environment as resend_environment
from django.conf import settings
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

MAP = "invite-create-map.conf"
ROUTES = "invitation-list-routes.conf"


def policy_environment(stage: Path) -> dict[str, str]:
    from zerver.lib.name_restrictions import DISPOSABLE_DOMAINS, OVERRIDE_ALLOW_EMAIL_DOMAINS

    environment = resend_environment(stage)
    path = Path(environment[CONFIG])
    policy = json.loads(path.read_text())
    policy.update(
        billing_enabled=False,  # The private proxy uses the same billing setting.
        initial_invitation_minutes=24 * 60 * settings.INVITATION_LINK_VALIDITY_DAYS,
        reserved_system_bot_emails=sorted(settings.CROSS_REALM_BOT_EMAILS),
        disposable_domains=sorted(DISPOSABLE_DOMAINS - OVERRIDE_ALLOW_EMAIL_DOMAINS),
    )
    path.write_text(json.dumps(policy))
    return environment


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from analytics.models import RealmCount
    from confirmation.models import Confirmation, confirmation_url_for
    from zerver.context_processors import common_context
    from zerver.models import PreregistrationUser, ScheduledEmail, Stream, UserProfile
    from zerver.models.clients import get_client

    realm = admin.user.realm
    was_invite_required = realm.invite_required
    client = get_client("website")
    stream = Stream.objects.get(realm=realm, name="Denmark")
    assert events.channel.queue_declare(QUEUE, durable=True).method.message_count == 0
    stats = RealmCount.objects.filter(realm=realm, property="invites_sent::day", subgroup=None)
    original_stats = dict(stats.values_list("id", "value"))
    charges = dict.fromkeys(counters, 0)
    errors: list[dict[str, object]] = []
    jobs = 0
    addresses: set[str] = set()
    audience = set(
        UserProfile.objects.filter(realm=realm, is_active=True, role__in=[100, 200]).values_list(
            "id", flat=True
        )
    )

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", admin.host, FORM, "/api/v1/invites")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        slug: str,
        *,
        actor: Actor = admin,
        web: bool = False,
        status: int = 200,
        minutes: int | None = 6 * 24 * 60,
        notify: bool = True,
        channels: bool = False,
        welcome: str | None = None,
    ) -> float:
        nonlocal jobs
        address = f"stage-three-first-{slug}@example.invalid" if status == 200 else slug
        if status == 200:
            addresses.add(address)
        route = f"{'/json' if web else '/api/v1'}/invites?client=website&extra=1"
        data = {
            "invitee_emails": address,
            "stream_ids": json.dumps([stream.id] if channels else []),
            "invite_expires_in_minutes": json.dumps(minutes),
            "notify_referrer_on_join": json.dumps(notify),
        }
        if welcome is not None:
            data["welcome_message_custom_text"] = welcome
        counter = counters[actor.id]
        before = counter.sample()
        stat_count = sum(stats.values_list("value", flat=True))
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "POST",
            actor.host,
            {**(actor.web if web else actor.basic), **FORM},
            route,
            body=urlencode(data),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response, peer)
        counter.record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="invite_users_backend",
            since=since,
            label=route,
        )
        body = json.loads(response[1])
        if status != 200:
            errors.append(body)
            assert sum(stats.values_list("value", flat=True)) == stat_count
            assert events.channel.basic_get(QUEUE, auto_ack=True)[0] is None
            events.assert_empty()
            return elapsed

        assert body == {"msg": "", "result": "success", "ignored_parameters_unsupported": ["extra"]}
        row = PreregistrationUser.objects.get(email=address, realm=realm)
        assert row.referred_by_id == actor.id and row.invited_as == 400
        assert not row.full_name_validated and row.full_name == "" and row.password_required
        assert (
            row.status == 0
            and not row.realm_creation
            and not row.include_realm_default_subscriptions
        )
        assert row.welcome_message_custom_text == welcome and row.notify_referrer_on_join == notify
        assert sorted(row.streams.values_list("id", flat=True)) == ([stream.id] if channels else [])
        confirmation = row.confirmation.get(type=Confirmation.INVITATION)
        assert confirmation.realm_id == realm.id
        if minutes is None:
            assert confirmation.expiry_date is None
        else:
            assert confirmation.expiry_date - confirmation.date_sent == timedelta(minutes=minutes)
        activation = confirmation_url_for(confirmation)
        assert sum(stats.values_list("value", flat=True)) == stat_count + 1
        deliveries = []

        def queued() -> bool:
            method, _, message = events.channel.basic_get(QUEUE, auto_ack=True)
            if method is None:
                return False
            deliveries.append(json.loads(message))
            return True

        wait_until(queued, timeout=3)
        [message] = deliveries
        assert parsedate_to_datetime(message.pop("date")) == row.invited_at.replace(microsecond=0)
        sender = message.pop("from_address")
        assert (
            sender == parseaddr(settings.NOREPLY_EMAIL_ADDRESS)[1]
            or settings.ADD_TOKENS_TO_NOREPLY_ADDRESS
        )
        assert message == {
            "template_prefix": "zerver/emails/invitation",
            "to_emails": [address],
            "language": realm.default_language,
            "remove_suppressed_destination": True,
            "realm_id": realm.id,
            "context": {
                "referrer_full_name": actor.user.full_name,
                "referrer_email": actor.user.delivery_email,
                "activate_url": activation,
                "referrer_realm_name": realm.name,
                "corporate_enabled": settings.CORPORATE_ENABLED,
            },
        }
        upcoming = ScheduledEmail.objects.filter(
            address=address, type=ScheduledEmail.INVITATION_REMINDER
        )
        if minutes is not None and minutes >= 4 * 24 * 60:
            reminder = upcoming.get()
            assert (
                abs(
                    (
                        reminder.scheduled_timestamp
                        - (confirmation.expiry_date - timedelta(days=2))
                    ).total_seconds()
                )
                < 2
            )
            context = common_context(actor.user)
            context.update(
                activate_url=activation,
                referrer_name=actor.user.full_name,
                referrer_email=actor.user.delivery_email,
                referrer_realm_name=realm.name,
            )
            assert json.loads(reminder.data)["context"] == context
        else:
            assert not upcoming.exists()
        notice = events.next()
        assert notice["event"] == {"type": "invites_changed"}
        assert set(notice["users"]) == audience | {actor.id}
        jobs += 1
        events.count += 1
        events.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str, prefix: str) -> float:
        request(fallback, member.user.delivery_email, status=400)
        request(fallback, "invalid-address", status=400, web=True)
        request(
            fallback,
            "unauthorized-welcome@example.invalid",
            actor=member,
            status=400,
            welcome="Admin only",
        )
        return median(
            [
                request(
                    upstream,
                    prefix + "-long",
                    web=True,
                    channels=True,
                    welcome="Welcome to the team",
                ),
                request(upstream, prefix + "-short", minutes=60, notify=False),
                request(upstream, prefix + "-never", web=True, minutes=None, actor=member),
            ]
        )

    try:
        realm.invite_required = True
        realm.save(update_fields=["invite_required"])
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address, "django")
        reference, errors = errors, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}", "rust")
            assert errors == reference
        proxy.disable_route(ROUTES)
        ready()
        request(proxy.django_address, "rollback")
        for uid, counter in counters.items():
            counter.verify_total(charges[uid])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} invitation TLS requests, {activity.count} charges and activities, {jobs} email jobs and {events.count} realm events"
        )
        print(f"Median initial invite: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        realm.invite_required = was_invite_required
        realm.save(update_fields=["invite_required"])
        PreregistrationUser.objects.filter(realm=realm, email__in=addresses).delete()
        ScheduledEmail.objects.filter(realm=realm, address__in=addresses).delete()
        stats.exclude(id__in=original_stats).delete()
        for pk, value in original_stats.items():
            stats.filter(id=pk).update(value=value)

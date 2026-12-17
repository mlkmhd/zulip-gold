# ruff: noqa: INP001
"""Replay invitation resend with an isolated broker and no email consumer."""

from __future__ import annotations

import json
import re
from datetime import timedelta
from email.utils import parseaddr, parsedate_to_datetime
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlsplit

from check_draft_workflow import Actor, Events
from django.conf import settings
from django.core.management import call_command
from django.db.models import QuerySet
from django.utils.timezone import now
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_INVITE_RESEND_POLICY"
MAP = "invite-resend-map.conf"
ROUTES = "invite-resend-routes.conf"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
QUEUE = "email_senders"


def policy_environment(stage: Path) -> dict[str, str]:
    public = stage / "invite-resend-public-policy.json"
    policy = stage / "invite-resend-policy.json"
    call_command("export_rust_public_settings", public)
    policy.write_text(
        json.dumps(
            {
                "open_realm_creation": False,  # private_read_proxy explicitly configures this deployment
                "development_log_emails": settings.DEVELOPMENT_LOG_EMAILS,
                "corporate_enabled": settings.CORPORATE_ENABLED,
                "from_address": parseaddr(settings.NOREPLY_EMAIL_ADDRESS)[1],
                "tokenized_from_address": (
                    parseaddr(settings.TOKENIZED_NOREPLY_EMAIL_ADDRESS)[1]
                    if settings.ADD_TOKENS_TO_NOREPLY_ADDRESS
                    else None
                ),
            }
        )
    )
    return {CONFIG: str(policy), "ZULIP_RUST_INVITATION_READ_POLICY": str(public)}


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
    from confirmation.models import Confirmation, confirmation_url_for, create_confirmation_object
    from zerver.context_processors import common_context
    from zerver.models import PreregistrationUser, ScheduledEmail
    from zerver.models.clients import get_client

    realm = admin.user.realm
    client = get_client("website")
    assert events.channel.queue_declare(QUEUE, durable=True).method.message_count == 0
    stats = RealmCount.objects.filter(realm=realm, property="invites_sent::day", subgroup=None)
    original = dict(stats.values_list("id", "value"))
    invites: list[tuple[PreregistrationUser, Confirmation]] = []
    for index, (referrer, duration) in enumerate(
        [(member, 10 * 24 * 60), (admin, 24 * 60), (admin, None)],
        start=1,
    ):
        invite = PreregistrationUser.objects.create(
            email=f"stage-three-invite-{index}@example.invalid",
            referred_by=referrer.user,
            realm=realm,
            invited_as=PreregistrationUser.INVITE_AS["MEMBER"],
        )
        confirmation = create_confirmation_object(
            invite,
            Confirmation.INVITATION,
            validity_in_minutes=duration,
            no_associated_realm_object=False,
        )
        ScheduledEmail.objects.create(
            scheduled_timestamp=now() + timedelta(days=1),
            data="{}",
            realm=realm,
            address=invite.email.upper(),
            type=ScheduledEmail.INVITATION_REMINDER,
        )
        invites.append((invite, confirmation))

    errors: list[dict[str, object]] = []
    charges = dict.fromkeys(counters, 0)
    jobs = 0
    addresses = {invite.email: confirmation for invite, confirmation in invites}

    def reminder(invite: PreregistrationUser) -> QuerySet[ScheduledEmail]:
        return ScheduledEmail.objects.filter(
            address__iexact=invite.email,
            type=ScheduledEmail.INVITATION_REMINDER,
        )

    def ready() -> None:
        consecutive = 0
        route = f"/api/v1/invites/{invites[0][0].id}/resend"

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", admin.host, FORM, route)[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        actor: Actor,
        target: PreregistrationUser,
        *,
        web: bool = False,
        status: int = 200,
    ) -> float:
        base = "/json" if web else "/api/v1"
        route = f"{base}/invites/{target.id}/resend?client=website&extra=1"
        headers = actor.web if web else actor.basic
        counter = counters[actor.id]
        before = counter.sample()
        count = sum(stats.values_list("value", flat=True))
        prev_reminders = list(reminder(target).values_list("id", flat=True))
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "POST",
            actor.host,
            {**headers, **FORM},
            route,
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1], route)
        body = json.loads(response[1])
        counter.record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="resend_user_invite_email",
            since=since,
            label=route,
        )
        events.assert_empty()
        if status != 200:
            errors.append(body)
            assert list(reminder(target).values_list("id", flat=True)) == prev_reminders
            assert sum(stats.values_list("value", flat=True)) == count
            assert events.channel.basic_get(QUEUE, auto_ack=True)[0] is None
            return elapsed
        assert body == {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}
        target.refresh_from_db()
        assert target.status == 0
        confirmation = addresses[target.email]
        confirmation.refresh_from_db()
        assert sum(stats.values_list("value", flat=True)) == count + 1
        deliveries: list[dict[str, object]] = []

        def queued() -> bool:
            method, _, message = events.channel.basic_get(QUEUE, auto_ack=True)
            if method is None:
                return False
            deliveries.append(json.loads(message))
            return True

        wait_until(queued, timeout=3)
        assert len(deliveries) == 1
        message = deliveries[0]
        assert abs(parsedate_to_datetime(message.pop("date")).timestamp() - since) < 5
        sender = message.pop("from_address")
        if settings.ADD_TOKENS_TO_NOREPLY_ADDRESS:
            pattern = re.escape(parseaddr(settings.TOKENIZED_NOREPLY_EMAIL_ADDRESS)[1]).replace(
                re.escape("{token}"),
                "[a-z2-7]{24}",
            )
            assert re.fullmatch(pattern, sender)
        else:
            assert sender == parseaddr(settings.NOREPLY_EMAIL_ADDRESS)[1]
        activation = confirmation_url_for(confirmation)
        referrer = target.referred_by
        assert referrer is not None
        assert message == {
            "template_prefix": "zerver/emails/invitation",
            "to_emails": [target.email],
            "language": realm.default_language,
            "remove_suppressed_destination": True,
            "realm_id": realm.id,
            "context": {
                "referrer_full_name": referrer.full_name,
                "referrer_email": referrer.delivery_email,
                "activate_url": activation,
                "referrer_realm_name": realm.name,
                "corporate_enabled": settings.CORPORATE_ENABLED,
            },
        }
        assert urlsplit(activation).path.endswith(confirmation.confirmation_key)
        scheduled = reminder(target)
        if confirmation.expiry_date and confirmation.expiry_date > now() + timedelta(days=4):
            upcoming = scheduled.get()
            assert upcoming.id not in prev_reminders
            due = confirmation.expiry_date - timedelta(days=2)
            assert abs((upcoming.scheduled_timestamp - due).total_seconds()) < 2
            expected = common_context(referrer)
            expected.update(
                activate_url=activation,
                referrer_name=referrer.full_name,
                referrer_email=referrer.delivery_email,
                referrer_realm_name=realm.name,
            )
            assert json.loads(upcoming.data) == {
                "template_prefix": "zerver/emails/invitation_reminder",
                "from_name": None,
                "from_address": "TOKENIZED_NO_REPLY",
                "language": realm.default_language,
                "context": expected,
            }
        else:
            assert not scheduled.exists()
        nonlocal jobs
        jobs += 1
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        long, short, never = (invite for invite, _ in invites)
        request(fallback, member, short, status=400)
        return median(
            [
                request(upstream, member, long, web=True),
                request(upstream, admin, short),
                request(upstream, admin, never, web=True),
                request(upstream, admin, long),
            ][1:]
        )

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
        request(proxy.django_address, member, invites[0][0], web=True)
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        assert events.channel.basic_get(QUEUE, auto_ack=True)[0] is None
        print(
            f"{proxy.requests} resend TLS requests, {activity.count} quota charges and activities, {jobs} email jobs"
        )
        print(f"Median resend: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        for invite, confirmation in invites:
            reminder(invite).delete()
            confirmation.delete()
            invite.delete()
        stats.exclude(id__in=original).delete()
        for id, value in original.items():
            stats.filter(id=id).update(value=value)

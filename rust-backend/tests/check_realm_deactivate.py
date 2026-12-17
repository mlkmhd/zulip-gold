# ruff: noqa: INP001
"""Replay deactivation of a disposable organization with an isolated email queue."""

from __future__ import annotations

import json
from datetime import timedelta
from http.cookies import SimpleCookie
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode
from zoneinfo import ZoneInfo

from check_draft_workflow import Actor, Events
from check_draft_workflow import actor as account_session
from check_invite_resend import QUEUE
from check_user_deactivate import deactivate_environment as cache_environment
from django.conf import settings
from django.utils.timezone import get_current_timezone_name, now
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_REALM_DEACTIVATE_CONFIG"
MAP = "realm-deactivate-map.conf"
ROUTES = "realm-deactivate-routes.conf"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}


def deactivate_environment(stage: Path) -> dict[str, str]:
    from scripts.lib.zulip_tools import get_tzdata_zi
    from zerver.lib.send_email import FromAddress

    config = stage / "realm-deactivate.json"
    config.touch(mode=0o600)
    with get_tzdata_zi() as tzdata:
        tzdata_file = tzdata.name
    config.write_text(
        json.dumps(
            {
                "billing_enabled": False,
                "push_bouncer": False,
                "email_always_enqueued": True,
                "support_email": FromAddress.SUPPORT,
                "installation_name": settings.INSTALLATION_NAME,
                "default_time_zone": get_current_timezone_name(),
                "tzdata_file": tzdata_file,
                "min_deletion_days": settings.MIN_DEACTIVATED_REALM_DELETION_DAYS,
                "max_deletion_days": settings.MAX_DEACTIVATED_REALM_DELETION_DAYS,
            }
        )
    )
    return {CONFIG: str(config), **cache_environment(stage)}


def exercise(
    proxy: PrivateReadProxy,
    owner: Actor,
    admin: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from django.contrib.sessions.models import Session

    from zerver.lib.cache import active_user_ids_cache_key, cache_get, user_profile_by_id_cache_key
    from zerver.lib.send_email import FromAddress
    from zerver.lib.timezone import canonicalize_timezone
    from zerver.lib.user_counts import realm_user_count_by_role
    from zerver.models import RealmAuditLog, ScheduledEmail
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.users import active_user_ids, get_user_profile_by_id

    realm = owner.user.realm
    assert owner.user.is_realm_owner and not admin.user.is_realm_owner
    assert not realm.deactivated and realm.scheduled_deletion_date is None
    assert not ScheduledEmail.objects.filter(realm=realm).exists()
    assert events.channel.queue_declare(QUEUE, durable=True).method.message_count == 0
    client = get_client("website")
    charges = dict.fromkeys(counters, 0)
    original_audits = set(RealmAuditLog.objects.filter(realm=realm).values_list("id", flat=True))
    cohort = set(active_user_ids(realm.id))
    role_counts = realm_user_count_by_role(realm)
    owners = {user.delivery_email: user for user in realm.get_human_owner_users()}
    errors: list[object] = []
    jobs = 0
    duration = max(settings.MIN_DEACTIVATED_REALM_DELETION_DAYS or 1, 3)
    maximum = settings.MAX_DEACTIVATED_REALM_DELETION_DAYS
    if maximum is not None:
        duration = min(duration, maximum)
    assert duration > 0

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("POST", owner.host, FORM, "/api/v1/realm/deactivate")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        *,
        actor: Actor = owner,
        web: bool = False,
        delay: int | None = duration,
        status: int = 200,
    ) -> float:
        nonlocal jobs
        with account_session(actor.user) as fresh, account_session(admin.user) as another:
            email = ScheduledEmail.objects.create(
                realm=realm,
                scheduled_timestamp=now() + timedelta(days=7),
                type=ScheduledEmail.INVITATION_REMINDER,
                data="{}",
                address="deactivate-fixture@example.invalid",
            )
            email.users.add(owner.id, admin.id)
            session_ids = [
                SimpleCookie(item.web["Cookie"])[settings.SESSION_COOKIE_NAME].value
                for item in (fresh, another)
            ]
            visible = get_user_profile_by_id(owner.id)
            assert not visible.realm.deactivated
            assert set(active_user_ids(realm.id)) == cohort
            assert cache_get(user_profile_by_id_cache_key(owner.id)) is not None
            assert cache_get(active_user_ids_cache_key(realm.id)) is not None
            counter = counters[fresh.id]
            before = counter.sample()
            since = int(time())
            path = f"{'/json' if web else '/api/v1'}/realm/deactivate?client=website&extra=1"
            start = perf_counter()
            response, address = proxy.observe(
                "POST",
                fresh.host,
                {**(fresh.web if web else fresh.basic), **FORM},
                path,
                body=urlencode({"deletion_delay_days": json.dumps(delay)}),
            )
            elapsed = (perf_counter() - start) * 1000
            assert (response[0], address) == (status, upstream), (response, address)
            counter.record_allowed(before, response, path, status=status)
            charges[fresh.id] += 1
            activity.expect(
                user_id=fresh.id,
                client_id=client.id,
                query="deactivate_realm",
                since=since,
                label=path,
            )
            body = json.loads(response[1])
            realm.refresh_from_db()
            if status != 200:
                assert not realm.deactivated
                assert ScheduledEmail.objects.filter(id=email.id).exists()
                email.delete()
                assert Session.objects.filter(session_key__in=session_ids).count() == 2
                errors.append(body)
                events.assert_empty()
                return elapsed
            assert body == {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
            assert realm.deactivated and not ScheduledEmail.objects.filter(id=email.id).exists()
            assert not Session.objects.filter(session_key__in=session_ids).exists()
            assert cache_get(user_profile_by_id_cache_key(owner.id)) is None
            cached_audience = cache_get(active_user_ids_cache_key(realm.id))
            if cached_audience is not None:
                assert set(cached_audience[0]) == cohort
            audit = RealmAuditLog.objects.filter(
                realm=realm, event_type=AuditLogEventType.REALM_DEACTIVATED
            ).latest("id")
            assert audit.acting_user_id == actor.id
            assert audit.extra_data == {
                RealmAuditLog.ROLE_COUNT: role_counts,
                "deactivation_reason": "owner_request",
            }
            if delay is not None:
                assert realm.scheduled_deletion_date is not None
                assert (
                    abs(
                        (realm.scheduled_deletion_date - audit.event_time).total_seconds()
                        - delay * 86400
                    )
                    < 2
                )
            else:
                assert realm.scheduled_deletion_date is None
            notice = events.next()
            assert notice["event"] == {"type": "realm", "op": "deactivated", "realm_id": realm.id}
            assert set(notice["users"]) == cohort
            events.count += 1
            events.assert_empty()
            for _ in owners:
                deliveries = []

                def received(deliveries: list = deliveries) -> bool:
                    method, _, payload = events.channel.basic_get(QUEUE, auto_ack=True)
                    if method is None:
                        return False
                    deliveries.append(json.loads(payload))
                    return True

                wait_until(received, timeout=4)
                [delivery] = deliveries
                [email_address] = delivery["to_emails"]
                recipient = owners[email_address]
                zone = ZoneInfo(
                    canonicalize_timezone(recipient.timezone or get_current_timezone_name())
                )
                deletion = realm.scheduled_deletion_date
                context = {
                    "realm_name": realm.name,
                    "is_demo_organization": False,
                    "acting_user": True,
                    "initiated_deactivation": actor.id == recipient.id,
                    "event_date": audit.event_time.astimezone(zone).date().isoformat(),
                    "data_already_deleted": False,
                    "scheduled_deletion_date": None
                    if deletion is None
                    else deletion.astimezone(zone).date().isoformat(),
                }
                if actor.id != recipient.id:
                    context["deactivating_owner"] = actor.user.full_name
                assert delivery == {
                    "template_prefix": "zerver/emails/realm_deactivated",
                    "to_user_ids": None,
                    "to_emails": [email_address],
                    "from_name": FromAddress.security_email_from_name(
                        language=recipient.default_language
                    ),
                    "from_address": FromAddress.SUPPORT,
                    "reply_to_email": None,
                    "language": recipient.default_language,
                    "date": None,
                    "context": context,
                    "realm_id": realm.id,
                    "remove_suppressed_destination": False,
                }
                jobs += 1
            assert events.channel.basic_get(QUEUE, auto_ack=True)[0] is None
            realm.deactivated = False
            realm.scheduled_deletion_date = None
            realm.save(update_fields=["deactivated", "scheduled_deletion_date"])
            return elapsed

    def replay(upstream: str, fallback: str) -> float:
        request(fallback, actor=admin, web=True, status=400)
        samples = [request(upstream), request(upstream, web=True)]
        if maximum is None:
            samples.append(request(upstream, delay=None))
        return median(samples)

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
        request(proxy.django_address, web=True)
        for uid, counter in counters.items():
            counter.verify_total(charges[uid])
        activity.assert_empty()
        print(
            f"{proxy.requests} organization deactivation TLS requests, {activity.count} charges and activities, {jobs} email jobs and {events.count} ordered realm events"
        )
        print(f"Median realm deactivation: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        realm.deactivated = False
        realm.scheduled_deletion_date = None
        realm.save(update_fields=["deactivated", "scheduled_deletion_date"])
        RealmAuditLog.objects.filter(realm=realm).exclude(id__in=original_audits).delete()
        ScheduledEmail.objects.filter(
            realm=realm, address="deactivate-fixture@example.invalid"
        ).delete()

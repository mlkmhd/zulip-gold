# ruff: noqa: INP001
"""Rehearse transactional invitation revocation and referrer notifications."""

from __future__ import annotations

import json
from datetime import timedelta
from secrets import token_hex
from statistics import median
from time import perf_counter, time

from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/invites"
WEB = "/json/invites"
MAP = "invitation-write-map.conf"
ROUTES = "invitation-write-routes.conf"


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
    from django.utils.timezone import now as timezone_now

    from confirmation.models import Confirmation
    from zerver.models import MultiuseInvite, PreregistrationUser, RealmAuditLog, ScheduledEmail
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType

    realm = admin.user.realm
    client = get_client("website")
    audit = RealmAuditLog.objects.filter(
        realm=realm, event_type=AuditLogEventType.INVITATION_REVOKED
    )
    written = audit.filter(id__gt=audit.order_by("-id").values_list("id", flat=True).first() or 0)
    output: list[dict[str, object]] = []
    emails: list[int] = []
    links: list[int] = []
    confirmation_ids: list[int] = []
    reminders: list[int] = []

    def create(
        name: str,
        referrer: Actor,
        *,
        link: bool = False,
        owner_role: bool = False,
        expired: bool = False,
    ) -> tuple[MultiuseInvite | PreregistrationUser, Confirmation]:
        roles = PreregistrationUser.INVITE_AS
        role = roles["REALM_OWNER"] if owner_role else roles["MEMBER"]
        invitation: MultiuseInvite | PreregistrationUser
        if link:
            invitation = MultiuseInvite.objects.create(
                realm=realm, referred_by=referrer.user, invited_as=role
            )
            links.append(invitation.id)
            kind = Confirmation.MULTIUSE_INVITE
        else:
            invitation = PreregistrationUser.objects.create(
                realm=realm,
                referred_by=referrer.user,
                email=f"{name}@stage-three.test",
                invited_as=role,
            )
            emails.append(invitation.id)
            kind = Confirmation.INVITATION
        now = timezone_now()
        confirmation = Confirmation.objects.create(
            realm=realm,
            content_type=ContentType.objects.get_for_model(invitation),
            object_id=invitation.id,
            type=kind,
            date_sent=now,
            expiry_date=now + timedelta(days=-1 if expired else 1),
            confirmation_key=token_hex(20),
        )
        confirmation_ids.append(confirmation.id)
        return invitation, confirmation

    def reminder(address: str, kind: int) -> ScheduledEmail:
        row = ScheduledEmail.objects.create(
            realm=realm,
            scheduled_timestamp=timezone_now() + timedelta(days=1),
            address=address,
            type=kind,
            data="{}",
        )
        reminders.append(row.id)
        return row

    def request(
        path: str,
        actor: Actor,
        id: int,
        upstream: str,
        *,
        link: bool = False,
        status: int = 200,
    ) -> float:
        url = f"{path}/multiuse/{id}" if link else f"{path}/{id}"
        auth = actor.basic if path == API else actor.web
        counter = counters[actor.id]
        before = counter.sample()
        since = int(time())
        begin = perf_counter()
        response, peer = proxy.observe("DELETE", actor.host, auth, url + "?client=website&extra=1")
        duration = (perf_counter() - begin) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="revoke_multiuse_invite" if link else "revoke_user_invite",
            since=since,
            label=path,
        )
        reply = json.loads(response[1])
        output.append(reply)
        if status == 200:
            assert reply == {
                "result": "success",
                "msg": "",
                "ignored_parameters_unsupported": ["extra"],
            }
        return duration

    def revoke(
        path: str,
        actor: Actor,
        prepared: tuple[MultiuseInvite | PreregistrationUser, Confirmation],
        upstream: str,
    ) -> float:
        invite, confirmation = prepared
        duration = request(
            path, actor, invite.id, upstream, link=isinstance(invite, MultiuseInvite)
        )
        invite.refresh_from_db()
        assert invite.status == 2
        confirmation.refresh_from_db()
        row = written.latest("id")
        assert row.acting_user_id == actor.id
        assert row.extra_data == {
            "confirmation_id": confirmation.id,
            "invitation_type": confirmation.type,
            "invitation_object_id": invite.id,
        }
        notice = events.next()
        expected = set(realm.get_admin_users_and_bots().values_list("id", flat=True))
        assert set(notice["users"]) == expected | {invite.referred_by_id}
        assert notice["event"] == {"type": "invites_changed"}
        events.count += 1
        return duration

    def ready() -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            available = all(
                proxy.request("DELETE", admin.host, {}, f"{path}/{suffix}")[0] in {401, 403}
                for path, suffix in ((API, "1"), (WEB, "multiuse/1"))
            )
            consecutive = consecutive + 1 if available else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    def replay(upstream: str, fallback: str) -> float:
        own = create("own", member)
        invite, _ = own
        assert isinstance(invite, PreregistrationUser)
        exact = reminder(invite.email, ScheduledEmail.INVITATION_REMINDER)
        case_variant = reminder(invite.email.upper(), ScheduledEmail.INVITATION_REMINDER)
        other_type = reminder(invite.email, ScheduledEmail.WELCOME)
        unrelated = reminder("other@stage-three.test", ScheduledEmail.INVITATION_REMINDER)
        revoke(API, member, own, upstream)
        assert set(
            ScheduledEmail.objects.filter(
                id__in=[exact.id, case_variant.id, other_type.id, unrelated.id]
            ).values_list("id", flat=True)
        ) == {other_type.id, unrelated.id}
        request(WEB, member, invite.id, fallback, status=400)
        link = create("link", member, link=True)
        revoke(WEB, admin, link, upstream)
        request(API, admin, link[0].id, fallback, link=True, status=400)
        owner_link = create("owner", member, link=True, owner_role=True)
        request(WEB, admin, owner_link[0].id, fallback, link=True, status=400)
        owned_by_admin = create("admin", admin)
        request(WEB, member, owned_by_admin[0].id, fallback, status=400)
        request(API, admin, 0, fallback, status=400)
        durations = [
            revoke(
                API if index % 2 == 0 else WEB,
                admin,
                create(f"measure-{index}", member, link=index % 2 == 1, expired=True),
                upstream,
            )
            for index in range(6)
        ]
        events.assert_empty()
        return median(durations[2:])

    try:
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, output = output, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert output == reference
        before = counters[admin.id].sample()
        assert proxy.request("DELETE", admin.host, admin.basic, f"{API}/1")[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        revoke(WEB, admin, create("restore", admin), proxy.django_address)
        events.assert_empty()
        activity.assert_empty()
        counters[admin.id].verify_total(21)
        counters[member.id].verify_total(6)
        assert events.count == written.count() == 17
        print(
            f"{proxy.requests} invitation TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered invite events"
        )
        print(
            f"Median invitation DELETE over four warmed samples: Django {django_ms:.2f} ms, "
            f"Rust {rust_ms:.2f} ms"
        )
    finally:
        ScheduledEmail.objects.filter(id__in=reminders).delete()
        Confirmation.objects.filter(id__in=confirmation_ids).delete()
        PreregistrationUser.objects.filter(id__in=emails).delete()
        MultiuseInvite.objects.filter(id__in=links).delete()
        written.delete()

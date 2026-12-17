# ruff: noqa: INP001
"""Compare local export deletion with synthetic files and no external worker."""

from __future__ import annotations

import json
from datetime import timedelta
from pathlib import Path
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING
from uuid import uuid4

from check_draft_workflow import Actor, Events
from django.utils.timezone import now
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import RealmExport

CONFIG = "ZULIP_RUST_LOCAL_EXPORT_DELETE_ROOT"
MAP = "realm-export-delete-map.conf"
ROUTES = "realm-export-delete-routes.conf"
OK = {"result": "success", "msg": ""}


def export_delete_environment(stage: Path) -> dict[str, str]:
    from zerver.models import Realm

    realm = Realm.objects.get(string_id="zulip")
    return {
        CONFIG: str(stage / "uploads"),
        "ZULIP_RUST_LOCAL_EXPORT_ORIGINS": json.dumps({realm.id: realm.url}),
    }


def exercise(
    proxy: PrivateReadProxy,
    owner: Actor,
    admin: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.export import get_realm_exports_serialized
    from zerver.models import RealmAuditLog, RealmExport
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType

    root = Path(environment[CONFIG])
    root.mkdir(exist_ok=True)
    realm = owner.user.realm
    client = get_client("website")
    recipients = set(realm.get_human_admin_users().values_list("id", flat=True))
    charges = dict.fromkeys(counters, 0)
    rows: list[RealmExport] = []
    errors: list[dict[str, object]] = []

    def seed(
        status: int = RealmExport.SUCCEEDED, *, file_exists: bool = True
    ) -> tuple[RealmExport, Path]:
        token = uuid4().hex[:24]
        suffix = f"exports/{realm.id}/{token}/zulip-export-fixture.tar.gz"
        path = root / "avatars" / suffix
        if file_exists:
            path.parent.mkdir(parents=True)
            path.write_bytes(b"synthetic export fixture")
        row = RealmExport.objects.create(
            realm=realm,
            type=RealmExport.EXPORT_PUBLIC,
            acting_user=owner.user,
            status=status,
            date_requested=now() - timedelta(days=9),
            export_path=f"/user_avatars/{suffix}",
        )
        rows.append(row)
        return row, path

    def request(
        actor: Actor,
        row: RealmExport,
        upstream: str,
        *,
        web: bool = False,
        status: int = 200,
    ) -> float:
        prefix = "/json" if web else "/api/v1"
        route = f"{prefix}/export/realm/{row.id}?client=website&extra=1"
        headers = actor.web if web else actor.basic
        counter = counters[actor.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe("DELETE", actor.host, headers, route)
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1], route)
        body = json.loads(response[1])
        counter.record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="delete_realm_export",
            since=since,
            label=route,
        )
        if status != 200:
            errors.append(body)
            events.assert_empty()
            return elapsed
        assert body == OK
        row.refresh_from_db()
        assert row.status == RealmExport.DELETED and row.date_deleted is not None
        audit = RealmAuditLog.objects.get(
            realm=realm,
            event_type=AuditLogEventType.REALM_EXPORT_DELETED,
            extra_data={"realm_export_id": row.id},
        )
        assert audit.acting_user_id == actor.id and audit.event_time == row.date_deleted
        notice = events.next()
        assert set(notice["users"]) == recipients
        assert notice["event"] == {
            "type": "realm_export",
            "exports": get_realm_exports_serialized(realm),
        }
        events.count += 1
        events.assert_empty()
        return elapsed

    def ready(row: RealmExport) -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("DELETE", owner.host, {}, f"/api/v1/export/realm/{row.id}")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def clear() -> None:
        for row in rows:
            RealmAuditLog.objects.filter(
                realm=realm,
                event_type=AuditLogEventType.REALM_EXPORT_DELETED,
                extra_data={"realm_export_id": row.id},
            ).delete()
            row.delete()
        rows.clear()

    def replay(upstream: str, fallback: str) -> float:
        existing, path = seed()
        missing, missing_path = seed(file_exists=False)
        running, retained = seed(RealmExport.REQUESTED)
        timings = [request(admin, existing, upstream)]
        assert not path.exists()
        request(admin, existing, fallback, status=400)
        timings.append(request(owner, missing, upstream, web=True))
        assert not missing_path.exists()
        request(owner, running, fallback, web=True, status=400)
        assert retained.read_bytes() == b"synthetic export fixture"
        for index in range(4):
            row, path = seed()
            timings.append(request(owner, row, upstream, web=index % 2 == 0))
            assert not path.exists()
        clear()
        return median(timings[1:])

    try:
        probe, _ = seed(RealmExport.REQUESTED, file_exists=False)
        ready(probe)
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, errors = errors, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            probe, _ = seed(RealmExport.REQUESTED, file_exists=False)
            ready(probe)
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert errors == reference
        rollback, path = seed()
        before = counters[admin.id].sample()
        assert (
            proxy.request("DELETE", admin.host, admin.web, f"/json/export/realm/{rollback.id}")[0]
            == 502
        )
        assert path.exists() and counters[admin.id].sample().arrival == before.arrival
        rollback.refresh_from_db()
        assert rollback.status == RealmExport.SUCCEEDED
        proxy.disable_route(ROUTES)
        ready(rollback)
        request(admin, rollback, proxy.django_address, web=True)
        assert not path.exists()
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} local export deletion TLS requests, {activity.count} quota charges and activities, {events.count} ordered admin events and audit records"
        )
        print(f"Median local export deletion: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        clear()

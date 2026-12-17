# ruff: noqa: INP001
"""Replay linkifier writes against the private realm-settings fixture."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from django.conf import settings
from django.core.cache import cache
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, reserve_port, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/realm"
WEB = "/json/realm"
MAP = "linkifiers-write-map.conf"
ROUTES = "linkifiers-routes.conf"
CACHE_FLAG = "ZULIP_RUST_LINKIFIER_CACHE_MANIFEST"
PREFIX = "stage3-fixture"
PATTERN = rf"{PREFIX}#(?P<id>[0-9]+)"
EDITED = rf"{PREFIX}-next#(?P<id>[0-9]{{2,8}})"
TEMPLATE = "https://example.test/tickets/{id}"
ORDER = "ordered_linkifier_ids"


def cache_environment(stage: Path) -> dict[str, str]:
    from zerver.lib.cache import KEY_PREFIX
    from zerver.models.linkifiers import get_linkifiers_cache_key

    manifest = stage / "linkifier-cache.json"
    manifest.touch(mode=0o600)
    sample = cache.make_key(KEY_PREFIX + get_linkifiers_cache_key(0))
    manifest.write_text(
        json.dumps(
            {
                "address": settings.CACHES["default"]["LOCATION"],
                "key_prefixes": [sample.removesuffix("all_linkifiers_for_realm:0")],
            }
        )
    )
    return {CACHE_FLAG: str(manifest)}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.cache import cache_delete, cache_get
    from zerver.lib.per_request_cache import flush_per_request_cache
    from zerver.models import RealmAuditLog, RealmFilter, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.linkifiers import get_linkifiers_cache_key, linkifiers_for_realm
    from zerver.models.realm_audit_logs import AuditLogEventType

    client = get_client("website")
    realm = admin.user.realm
    recipients = set(
        UserProfile.objects.filter(realm=realm, is_active=True).values_list("id", flat=True)
    )
    saved = RealmFilter.objects.filter(realm=realm)
    originals = dict(saved.values_list("id", "order"))
    cache_key = get_linkifiers_cache_key(realm.id)
    audit_types = {
        AuditLogEventType.REALM_LINKIFIER_ADDED,
        AuditLogEventType.REALM_LINKIFIER_CHANGED,
        AuditLogEventType.REALM_LINKIFIER_REMOVED,
        AuditLogEventType.REALM_LINKIFIERS_REORDERED,
    }
    audit = RealmAuditLog.objects.filter(realm=realm, event_type__in=audit_types)
    written = audit.filter(id__gt=audit.order_by("-id").values_list("id", flat=True).first() or 0)
    audit_ids: list[int] = []
    assert not saved.filter(pattern__startswith=PREFIX).exists()

    def request(
        method: str,
        path: str,
        upstream: str,
        *,
        fields: dict[str, str] | None = None,
        status: int = 200,
        person: Actor = admin,
    ) -> tuple[dict[str, object], float]:
        headers = person.basic if path.startswith("/api/") else person.web
        counter = counters[person.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            method,
            person.host,
            {**headers, "Content-Type": "application/x-www-form-urlencoded"},
            path + "?client=website&extra=1",
            body=urlencode(fields or {}),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        query = {
            "POST": "create_linkifier",
            "PATCH": "update_linkifier",
            "DELETE": "delete_linkifier",
        }[method]
        if path.endswith("/linkifiers"):
            query = "reorder_linkifiers"
        activity.expect(
            user_id=person.id,
            client_id=client.id,
            query=query,
            since=since,
            label=path,
        )
        return json.loads(response[1]), elapsed

    def notify(event_type: AuditLogEventType, change: dict[str, object]) -> None:
        row = written.latest("id")
        audit_ids.append(row.id)
        present = list(
            saved.order_by("order").values(
                "pattern",
                "url_template",
                "id",
                "example_input",
                "reverse_template",
                "alternative_url_templates",
            )
        )
        flush_per_request_cache("linkifiers_for_realm")
        assert linkifiers_for_realm(realm.id) == present
        assert cache_get(cache_key) == (present,)
        assert row.event_type == event_type and not row.backfilled
        assert row.acting_user_id == (
            None if event_type == AuditLogEventType.REALM_LINKIFIER_REMOVED else admin.id
        )
        assert row.extra_data == {"realm_linkifiers": present, **change}
        notice = events.next()
        users = notice["users"]
        assert isinstance(users, list) and set(users) == recipients
        assert notice["event"] == {"type": "realm_linkifiers", "realm_linkifiers": present}
        events.count += 1
        events.assert_empty()

    ok: dict[str, object] = {"result": "success", "msg": ""}
    typed_ok = {**ok, "ignored_parameters_unsupported": ["extra"]}

    def create(
        alias: str, pattern: str, upstream: str, *, example: str | None = None
    ) -> tuple[int, float]:
        fields = {"pattern": f" {pattern} ", "url_template": f" {TEMPLATE} "}
        if example is not None:
            fields["example_input"] = example
        result, elapsed = request("POST", f"{alias}/filters", upstream, fields=fields)
        entry = saved.get(pattern=pattern)
        assert entry.url_template == TEMPLATE
        assert result == {**typed_ok, "id": entry.id}
        notify(
            AuditLogEventType.REALM_LINKIFIER_ADDED,
            {
                "added_linkifier": {
                    "id": entry.id,
                    "pattern": pattern,
                    "url_template": TEMPLATE,
                    "example_input": example,
                    "reverse_template": None,
                    "alternative_url_templates": [],
                }
            },
        )
        return entry.id, elapsed

    def remove(alias: str, id: int, upstream: str) -> None:
        fields = (
            saved.filter(id=id)
            .values(
                "pattern",
                "url_template",
                "example_input",
                "reverse_template",
                "alternative_url_templates",
            )
            .get()
        )
        assert request("DELETE", f"{alias}/filters/{id}", upstream)[0] == ok
        assert not saved.filter(id=id).exists()
        notify(AuditLogEventType.REALM_LINKIFIER_REMOVED, {"removed_linkifier": fields})

    def reorder(ids: list[int], upstream: str) -> None:
        assert (
            request(
                "PATCH",
                f"{WEB}/linkifiers",
                upstream,
                fields={ORDER: json.dumps(ids)},
            )[0]
            == typed_ok
        )
        assert list(saved.order_by("order").values_list("id", flat=True)) == ids
        notify(AuditLogEventType.REALM_LINKIFIERS_REORDERED, {})

    def replay(upstream: str, fallback: str) -> tuple[list[dict[str, object]], float]:
        original_order = list(saved.order_by("order").values_list("id", flat=True))
        linkifiers_for_realm(realm.id)
        id, _ = create(API, PATTERN, upstream)
        duplicate, _ = request(
            "POST",
            f"{WEB}/filters",
            fallback,
            fields={
                "pattern": PATTERN,
                "url_template": TEMPLATE,
            },
            status=400,
        )
        assert (
            request(
                "PATCH",
                f"{WEB}/filters/{id}",
                upstream,
                fields={"pattern": EDITED, "url_template": TEMPLATE},
            )[0]
            == typed_ok
        )
        updated = (
            saved.filter(id=id)
            .values(
                "pattern",
                "url_template",
                "id",
                "example_input",
                "reverse_template",
                "alternative_url_templates",
            )
            .get()
        )
        assert updated["pattern"] == EDITED
        notify(AuditLogEventType.REALM_LINKIFIER_CHANGED, {"changed_linkifier": updated})
        reorder([id, *reversed(original_order)], upstream)
        reorder([*original_order, id], upstream)
        errors = [duplicate]
        errors.extend(
            request(
                "PATCH", f"{API}/linkifiers", upstream, fields={ORDER: json.dumps(ids)}, status=400
            )[0]
            for ids in ([id, id], [id])
        )
        remove(API, id, upstream)
        errors.append(request("DELETE", f"{WEB}/filters/{id}", upstream, status=400)[0])
        errors.append(
            request(
                "POST",
                f"{WEB}/filters",
                fallback,
                fields={
                    "pattern": "(?",
                    "url_template": TEMPLATE,
                },
                status=400,
            )[0]
        )
        errors.append(
            request(
                "POST",
                f"{API}/filters",
                upstream,
                status=400,
                person=member,
                fields={
                    "pattern": PATTERN,
                    "url_template": TEMPLATE,
                },
            )[0]
        )
        events.assert_empty()
        durations = []
        for index in range(6):
            id, elapsed = create(API, rf"{PREFIX}-{index}#(?P<id>[0-9]+)", upstream)
            durations.append(elapsed)
            remove(WEB, id, upstream)
        return errors, median(durations[2:])

    def ready(upstream: str) -> None:
        def unauthenticated() -> bool:
            response, peer = proxy.observe(
                "POST",
                admin.host,
                {"Content-Type": "application/x-www-form-urlencoded"},
                f"{API}/filters",
                body=urlencode({"pattern": PATTERN, "url_template": TEMPLATE}),
            )
            return (response[0], peer) == (401, upstream)

        wait_until(unauthenticated, timeout=30)

    try:
        ready(proxy.django_address)
        expected, django_ms = replay(proxy.django_address, proxy.django_address)
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            fallback = f"{upstream} : {proxy.django_address}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            actual, rust_ms = replay(upstream, fallback)
            assert actual == expected

            id, _ = create(WEB, PATTERN, fallback, example=f"{PREFIX}#42")
            remove(WEB, id, upstream)

            manifest = Path(environment[CACHE_FLAG])
            original = manifest.read_text()
            try:
                faulty = {**json.loads(original), "address": f"127.0.0.1:{reserve_port()}"}
                manifest.write_text(json.dumps(faulty))
                failed, _ = request(
                    "POST",
                    WEB + "/filters",
                    upstream,
                    fields={
                        "pattern": PATTERN,
                        "url_template": TEMPLATE,
                    },
                    status=503,
                )
                assert failed["code"] == "SERVICE_UNAVAILABLE"
                assert not saved.filter(pattern=PATTERN).exists()
                assert written.count() == len(audit_ids)
                events.assert_empty()
            finally:
                manifest.write_text(original)

        before = counters[admin.id].sample()
        assert proxy.request("POST", admin.host, admin.basic, f"{API}/filters")[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        stable = 0

        def restored() -> bool:
            nonlocal stable
            if all(
                proxy.request("POST", admin.host, {}, f"{path}/filters")[0] in {401, 403}
                for path in (API, WEB)
            ):
                stable += 1
            else:
                stable = 0
            return stable >= 3

        wait_until(restored, timeout=30)
        id, _ = create(API, PATTERN, proxy.django_address)
        remove(WEB, id, proxy.django_address)
        activity.assert_empty()
        counters[admin.id].verify_total(49)
        counters[member.id].verify_total(2)
        assert len(audit_ids) == len(set(audit_ids)) == events.count == 38
        print(
            f"{proxy.requests} linkifier TLS requests, {activity.count} quota charges and activities, {events.count} realm events"
        )
        print(
            f"Median linkifier POST over four warmed samples: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms"
        )
    finally:
        saved.filter(pattern__startswith=PREFIX).delete()
        for id, order in originals.items():
            saved.filter(id=id).update(order=order)
        written.filter(id__in=audit_ids).delete()
        cache_delete(cache_key)

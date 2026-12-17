# ruff: noqa: INP001
"""Replay playground writes in the private realm-settings fixture."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

API = "/api/v1/realm/playgrounds"
WEB = "/json/realm/playgrounds"
MAP = "realm-playgrounds-write-map.conf"
ROUTES = "realm-playgrounds-write-routes.conf"
LANGUAGE = "stage3-fixture-rust"
TEMPLATE = "https://example.test/?code={code}"
NAME = "Stage three fixture playground"


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.models import RealmAuditLog, RealmPlayground, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.realm_playgrounds import get_realm_playgrounds

    client = get_client("website")
    realm = admin.user.realm
    recipients = set(
        UserProfile.objects.filter(realm=realm, is_active=True).values_list("id", flat=True)
    )
    saved = RealmPlayground.objects.filter(realm=realm, pygments_language=LANGUAGE)
    audit = RealmAuditLog.objects.filter(realm=realm, acting_user=admin.user)
    before_audit = audit.order_by("-id").values_list("id", flat=True).first() or 0
    written = audit.filter(id__gt=before_audit)
    audit_ids: list[int] = []
    original_language = realm.default_code_block_language
    form = {"name": NAME, "pygments_language": LANGUAGE, "url_template": TEMPLATE}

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
        activity.expect(
            user_id=person.id,
            client_id=client.id,
            query="add_realm_playground" if method == "POST" else "delete_realm_playground",
            since=since,
            label=path,
        )
        return json.loads(response[1]), elapsed

    def notification(event: dict[str, object]) -> None:
        message = events.next()
        users = message["users"]
        assert isinstance(users, list) and set(users) == recipients
        assert message["event"] == event
        events.count += 1

    def check_change(event_type: AuditLogEventType, key: str, data: dict[str, str | int]) -> None:
        row = written.latest("id")
        audit_ids.append(row.id)
        state = get_realm_playgrounds(realm)
        assert row.event_type == event_type and not row.backfilled
        assert row.extra_data == {"realm_playgrounds": state, key: data}
        notification({"type": "realm_playgrounds", "realm_playgrounds": state})
        events.assert_empty()

    def create(path: str, name: str, upstream: str) -> tuple[int, float]:
        reply, elapsed = request(
            "POST",
            path,
            upstream,
            fields={**form, "name": f" {name} ", "url_template": f" {TEMPLATE} "},
        )
        entry = saved.get(name=name)
        assert (entry.url_template, entry.pygments_language) == (TEMPLATE, LANGUAGE)
        assert reply == {
            "result": "success",
            "msg": "",
            "id": entry.id,
            "ignored_parameters_unsupported": ["extra"],
        }
        check_change(
            AuditLogEventType.REALM_PLAYGROUND_ADDED,
            "added_playground",
            {**form, "name": name, "id": entry.id},
        )
        return entry.id, elapsed

    def remove(
        path: str, id: int, name: str, upstream: str, *, clears_default: bool = False
    ) -> None:
        reply, _ = request("DELETE", f"{path}/{id}", upstream)
        assert reply == {
            "result": "success",
            "msg": "",
            "ignored_parameters_unsupported": ["extra"],
        }
        assert not saved.filter(id=id).exists()
        if clears_default:
            notification(
                {
                    "type": "realm",
                    "op": "update",
                    "property": "default_code_block_language",
                    "value": "",
                }
            )
            realm.refresh_from_db(fields=["default_code_block_language"])
            assert realm.default_code_block_language == ""
            property_audit = written.filter(
                event_type=AuditLogEventType.REALM_PROPERTY_CHANGED
            ).latest("id")
            audit_ids.append(property_audit.id)
            assert property_audit.extra_data == {
                RealmAuditLog.OLD_VALUE: LANGUAGE,
                RealmAuditLog.NEW_VALUE: "",
                "property": "default_code_block_language",
            }
        check_change(
            AuditLogEventType.REALM_PLAYGROUND_REMOVED, "removed_playground", {**form, "name": name}
        )

    def replay(upstream: str, fallback: str) -> tuple[list[dict[str, object]], float]:
        id, _ = create(API, NAME, upstream)
        duplicate, _ = request("POST", WEB, fallback, fields=form, status=400)
        remove(WEB, id, NAME, upstream)
        missing, _ = request("DELETE", f"{API}/{id}", upstream, status=400)
        errors = [duplicate, missing]
        errors.extend(
            request("POST", WEB, fallback, fields={**form, **fields}, status=400)[0]
            for fields in (
                {"url_template": "https://example.test/?empty=1"},
                {"pygments_language": "quote"},
            )
        )
        denied, _ = request("POST", WEB, upstream, fields=form, status=400, person=member)
        errors.append(denied)
        durations = []
        for index in range(6):
            name = f"{NAME} {index}"
            id, elapsed = create(API, name, upstream)
            durations.append(elapsed)
            remove(WEB, id, name, upstream)
        return errors, median(durations[2:])

    def ready(upstream: str) -> None:
        def unauthenticated() -> bool:
            response, peer = proxy.observe(
                "POST",
                admin.host,
                {"Content-Type": "application/x-www-form-urlencoded"},
                API,
                body=urlencode(form),
            )
            return (response[0], peer) == (401, upstream)

        wait_until(unauthenticated, timeout=30)

    assert not saved.exists()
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

            id, _ = create(WEB, NAME, upstream)
            realm.default_code_block_language = LANGUAGE
            realm.save(update_fields=["default_code_block_language"])
            remove(WEB, id, NAME, fallback, clears_default=True)

        before = counters[admin.id].sample()
        assert proxy.request("POST", admin.host, admin.basic, API)[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        stable = 0

        def restored() -> bool:
            nonlocal stable
            if all(
                proxy.request("POST", admin.host, {}, path)[0] in {401, 403} for path in (API, WEB)
            ):
                stable += 1
            else:
                stable = 0
            return stable >= 3

        wait_until(restored, timeout=30)
        id, _ = create(API, NAME, proxy.django_address)
        remove(WEB, id, NAME, proxy.django_address)
        activity.assert_empty()
        counters[admin.id].verify_total(40)
        counters[member.id].verify_total(2)
        assert len(audit_ids) == len(set(audit_ids)) == events.count == 33
        print(
            f"{proxy.requests} playground TLS requests, {activity.count} quota charges and activities, {events.count} realm events"
        )
        print(
            f"Median playground POST over four warmed samples: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms"
        )
    finally:
        saved.delete()
        written.filter(id__in=audit_ids).delete()
        realm.default_code_block_language = original_language
        realm.save(update_fields=["default_code_block_language"])

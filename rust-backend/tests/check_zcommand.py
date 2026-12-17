# ruff: noqa: INP001
"""Replay slash commands with the database, audit log and owner notifications."""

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

MAP = "zcommand-map.conf"
ROUTES = "zcommand-routes.conf"
FORM = {"Content-Type": "application/x-www-form-urlencoded", "Accept-Language": "en"}


def exercise(
    proxy: PrivateReadProxy,
    member: Actor,
    peer: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.cache import cache_delete, cache_get, user_profile_by_id_cache_key
    from zerver.models import RealmAuditLog, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.users import get_user_profile_by_id

    fields = ("color_scheme", "fluid_layout_width")
    account = UserProfile.objects.filter(id=member.id)
    peer_account = UserProfile.objects.filter(id=peer.id)
    original = account.values(*fields).get()
    peer_original = peer_account.values(*fields).get()
    initial = {"color_scheme": UserProfile.COLOR_SCHEME_AUTOMATIC, "fluid_layout_width": False}
    client = get_client("website")
    key = user_profile_by_id_cache_key(member.id)
    audit = RealmAuditLog.objects.filter(
        modified_user=member.user, event_type=AuditLogEventType.USER_SETTING_CHANGED
    )
    writes = audit.filter(id__gt=audit.order_by("-id").values_list("id", flat=True).first() or 0)
    snapshots: list[object] = []
    counter = counters[member.id]
    charges = 0

    def reset(values: dict[str, object]) -> None:
        writes.delete()
        account.update(**values)
        cache_delete(key)

    def ready(expected: str) -> None:
        def serving() -> bool:
            reply, upstream = proxy.observe(
                "POST", member.host, FORM, "/api/v1/zcommand", body="command=/ping"
            )
            return (reply[0], upstream) == (401, expected)

        wait_until(serving, timeout=30)

    def request(
        command: str,
        upstream: str,
        *,
        web: bool = False,
        status: int = 200,
        change: tuple[str, int | bool] | None = None,
    ) -> float:
        nonlocal charges
        old = account.values(*fields).get()
        assert all(
            getattr(get_user_profile_by_id(member.id), field) == old[field] for field in fields
        )
        audit_ids = list(writes.values_list("id", flat=True))
        path = ("/json" if web else "/api/v1") + "/zcommand?client=website&extra=1"
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, observed = proxy.observe(
            "POST",
            member.host,
            {**(member.web if web else member.basic), **FORM},
            path,
            body=urlencode({"command": command}),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], observed) == (status, upstream), (response, observed)
        counter.record_allowed(before, response, path, status=status)
        charges += 1
        activity.expect(
            user_id=member.id,
            client_id=client.id,
            query="zcommand_backend",
            since=since,
            label=path,
        )
        notice = None
        new_audit = writes.exclude(id__in=audit_ids)
        expected = old.copy()
        if change is None:
            assert not new_audit.exists()
        else:
            field, value = change
            expected[field] = value
            logged = new_audit.get()
            assert logged.acting_user_id == member.id
            assert logged.extra_data == {"property": field, "1": old[field], "2": value}
            assert cache_get(key) is None
            notice = events.next()
            assert notice == {
                "event": {
                    "type": "user_settings",
                    "op": "update",
                    "property": field,
                    "value": value,
                },
                "users": [member.id],
            }
            events.count += 1
        events.assert_empty()
        assert account.values(*fields).get() == expected
        assert peer_account.values(*fields).get() == peer_original
        body = json.loads(response[1])
        if status == 200:
            assert body["result"] == "success" and body["ignored_parameters_unsupported"] == [
                "extra"
            ]
        else:
            assert body["result"] == "error"
        headers = {key.lower(): value for key, value in response[2].items()}
        snapshots.append(
            (
                body,
                notice,
                expected,
                {
                    key: headers.get(key)
                    for key in (
                        "content-type",
                        "vary",
                        "cache-control",
                    )
                },
            )
        )
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        reset(initial)
        samples = [request("/ping", upstream)]
        samples.append(request("/dark", upstream, web=True, change=("color_scheme", 2)))
        samples.append(request("/dark", upstream))
        samples.append(request("/light", upstream, change=("color_scheme", 3)))
        samples.append(request("/light", upstream, web=True))
        samples.append(request("/fluid-width", upstream, change=("fluid_layout_width", True)))
        samples.append(request("/fluid-width", upstream, web=True))
        samples.append(
            request("/fixed-width", upstream, web=True, change=("fluid_layout_width", False))
        )
        samples.append(request("/fixed-width", upstream))
        request("/unknown", fallback, web=True, status=400)
        request("ping", fallback, status=400)
        return median(samples)

    try:
        ready(proxy.django_address)
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, snapshots = snapshots, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert snapshots == reference, (snapshots, reference)
            proxy.disable_route(ROUTES)
            ready(proxy.django_address)
            request("/ping", proxy.django_address, web=True)
        counter.verify_total(charges)
    finally:
        reset(original)

    print(f"slash commands: {charges} TLS requests, {events.count} owner events")
    print(f"slash commands median: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")

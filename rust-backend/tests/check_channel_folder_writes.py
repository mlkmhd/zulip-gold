# ruff: noqa: INP001
"""Replay folder writes and their ordered events in the private TLS fixture."""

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

API = "/api/v1/channel_folders"
WEB = "/json/channel_folders"
MAP = "channel-folders-write-map.conf"
ROUTES = "channel-folders-routes.conf"
PREFIX = "Stage three synthetic folder"


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.channel_folders import (
        get_channel_folder_data,
        get_channel_folder_payloads_in_realm,
    )
    from zerver.models import ChannelFolder, RealmAuditLog, Stream, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType

    client = get_client("website")
    realm = admin.user.realm
    folders = ChannelFolder.objects.filter(realm=realm)
    test_folders = folders.filter(name__startswith=PREFIX)
    assert not test_folders.exists()
    initial_order = dict(folders.values_list("id", "order"))
    stream = Stream.objects.filter(realm=realm, folder_id=None).first()
    assert stream is not None
    recipients = set(
        UserProfile.objects.filter(realm=realm, is_active=True).values_list("id", flat=True)
    )
    audit_types = AuditLogEventType

    def request(
        method: str,
        path: str,
        upstream: str,
        *,
        fields: dict[str, str] | None = None,
        status: int = 200,
        actor: Actor = admin,
    ) -> tuple[dict[str, object], float]:
        headers = actor.basic if path.startswith("/api/") else actor.web
        counter = counters[actor.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        query = "?client=website&extra=1"
        if method == "GET":
            query += "&include_archived=true"
        response, peer = proxy.observe(
            method,
            actor.host,
            {**headers, "Content-Type": "application/x-www-form-urlencoded"},
            path + query,
            body=urlencode(fields or {}),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        if method == "POST":
            handler = "create_channel_folder"
        elif method == "GET":
            handler = "get_channel_folders"
        elif path in (API, WEB):
            handler = "reorder_realm_channel_folders"
        else:
            handler = "update_channel_folder"
        activity.expect(
            user_id=actor.id, client_id=client.id, query=handler, since=since, label=path
        )
        return json.loads(response[1]), elapsed

    def success(reply: dict[str, object], **data: object) -> None:
        assert reply == {
            "result": "success",
            "msg": "",
            "ignored_parameters_unsupported": ["extra"],
            **data,
        }, reply

    def next_event(op: str, **fields: object) -> None:
        notice = events.next()
        users = notice["users"]
        assert isinstance(users, list) and set(users) == recipients
        assert notice["event"] == {"type": "channel_folder", "op": op, **fields}, notice["event"]
        events.count += 1

    def check_audit(folder: ChannelFolder, event: AuditLogEventType, **data: str) -> None:
        row = RealmAuditLog.objects.filter(realm=realm, modified_channel_folder=folder).latest("id")
        assert row.event_type == event and row.acting_user_id == admin.id
        assert row.extra_data == data and not row.backfilled

    def add(path: str, upstream: str, suffix: str) -> ChannelFolder:
        from dataclasses import asdict

        name = f"{PREFIX} {suffix}"
        params = {"name": name, "description": "Folder description"}
        reply, _ = request("POST", f"{path}/create", upstream, fields=params)
        row = test_folders.get(name=name)
        success(reply, channel_folder_id=row.id)
        assert row.rendered_description == "<p>Folder description</p>" and row.order == row.id
        check_audit(row, audit_types.CHANNEL_FOLDER_CREATED)
        next_event("add", channel_folder=asdict(get_channel_folder_data(row)))
        return row

    def restore() -> None:
        Stream.objects.filter(id=stream.id).update(folder=None)
        test_folders.delete()
        for id, order in initial_order.items():
            folders.filter(id=id).update(order=order)

    def replay(upstream: str, fallback: str) -> tuple[list[dict[str, object]], float]:
        first = add(API, upstream, "A")
        second = add(WEB, upstream, "B")
        duplicate, _ = request(
            "POST",
            f"{WEB}/create",
            upstream,
            fields={"name": first.name.upper(), "description": ""},
            status=400,
        )
        new_name = f"{PREFIX} renamed"
        reply, _ = request("PATCH", f"{API}/{first.id}", upstream, fields={"name": new_name})
        success(reply)
        check_audit(
            first, audit_types.CHANNEL_FOLDER_NAME_CHANGED, **{"1": first.name, "2": new_name}
        )
        next_event("update", channel_folder_id=first.id, data={"name": new_name})

        reply, _ = request(
            "PATCH", f"{WEB}/{first.id}", upstream, fields={"description": "Updated description"}
        )
        success(reply)
        check_audit(
            first,
            audit_types.CHANNEL_FOLDER_DESCRIPTION_CHANGED,
            **{"1": first.description, "2": "Updated description"},
        )
        next_event(
            "update",
            channel_folder_id=first.id,
            data={
                "description": "Updated description",
                "rendered_description": "<p>Updated description</p>",
            },
        )
        for path, archived in ((API, True), (WEB, False)):
            reply, _ = request(
                "PATCH",
                f"{path}/{second.id}",
                upstream,
                fields={"is_archived": json.dumps(archived)},
            )
            success(reply)
            second.refresh_from_db()
            assert second.is_archived == archived
            check_audit(
                second,
                audit_types.CHANNEL_FOLDER_ARCHIVED
                if archived
                else audit_types.CHANNEL_FOLDER_UNARCHIVED,
            )
            next_event("update", channel_folder_id=second.id, data={"is_archived": archived})
        reply, _ = request("PATCH", f"{WEB}/{second.id}", upstream, fields={"is_archived": "false"})
        success(reply)
        Stream.objects.filter(id=stream.id).update(folder_id=first.id)
        in_use, _ = request(
            "PATCH", f"{API}/{first.id}", upstream, fields={"is_archived": "true"}, status=400
        )
        invalid_order, _ = request("PATCH", WEB, upstream, fields={"order": "[]"}, status=400)
        order = [second.id, *initial_order, first.id, 0, second.id]
        reply, _ = request("PATCH", API, upstream, fields={"order": json.dumps(order)})
        success(reply)
        expected_order = {id: index for index, id in enumerate(order) if id != 0}
        assert dict(folders.values_list("id", "order")) == expected_order
        next_event("reorder", order=order)
        fallback_name = f"{PREFIX} Django"
        reply, _ = request(
            "PATCH",
            f"{WEB}/{first.id}",
            fallback,
            fields={"name": fallback_name, "description": "**Formatted description**"},
        )
        success(reply)
        first.refresh_from_db()
        assert first.name == fallback_name
        assert first.rendered_description == "<p><strong>Formatted description</strong></p>"
        next_event("update", channel_folder_id=first.id, data={"name": fallback_name})
        next_event(
            "update",
            channel_folder_id=first.id,
            data={
                "description": first.description,
                "rendered_description": first.rendered_description,
            },
        )
        missing, _ = request("PATCH", f"{API}/0", upstream, status=400)
        denied, _ = request(
            "POST",
            f"{WEB}/create",
            upstream,
            fields={"name": f"{PREFIX} denied", "description": ""},
            status=400,
            actor=member,
        )
        durations = []
        for index in range(6):
            name = f"{PREFIX} timing {index}"
            reply, elapsed = request("PATCH", f"{API}/{first.id}", upstream, fields={"name": name})
            success(reply)
            next_event("update", channel_folder_id=first.id, data={"name": name})
            durations.append(elapsed)
        reply, _ = request("GET", WEB, upstream)
        success(reply, channel_folders=get_channel_folder_payloads_in_realm(realm, True))
        events.assert_empty()
        restore()
        return [duplicate, in_use, invalid_order, missing, denied], median(durations[2:])

    def ready(upstream: str) -> None:
        consecutive = 0

        def unauthenticated() -> bool:
            nonlocal consecutive
            response, peer = proxy.observe(
                "POST",
                admin.host,
                {"Content-Type": "application/x-www-form-urlencoded"},
                f"{API}/create",
                body=urlencode({"name": f"{PREFIX} probe", "description": ""}),
            )
            consecutive = consecutive + 1 if (response[0], peer) == (401, upstream) else 0
            return consecutive >= 3

        wait_until(unauthenticated, timeout=30)

    try:
        ready(proxy.django_address)
        expected, django_ms = replay(proxy.django_address, proxy.django_address)
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            actual, rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert actual == expected

        before = counters[admin.id].sample()
        assert proxy.request("POST", admin.host, admin.basic, f"{API}/create")[0] == 502
        assert counters[admin.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        consecutive = 0

        def restored() -> bool:
            nonlocal consecutive
            available = all(
                proxy.request("POST", admin.host, {}, f"{path}/create")[0] in {401, 403}
                for path in (API, WEB)
            )
            consecutive = consecutive + 1 if available else 0
            return consecutive >= 3

        wait_until(restored, timeout=30)
        add(API, proxy.django_address, "rollback")
        events.assert_empty()
        activity.assert_empty()
        counters[admin.id].verify_total(41)
        counters[member.id].verify_total(2)
        assert events.count == 31
        print(
            f"{proxy.requests} folder TLS requests, {activity.count} quota charges and activities, "
            f"{events.count} ordered realm events"
        )
        print(
            f"Median folder PATCH over four warmed samples: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms"
        )
    finally:
        restore()

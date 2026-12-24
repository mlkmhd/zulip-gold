# ruff: noqa: INP001
"""Rehearse Rust realm setting updates, cache refresh and event order."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_api_key_write import cache_environment as key_cache_environment
from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_REALM_SETTINGS_CACHE_MANIFEST"
MAP = "realm-settings-write-map.conf"
ROUTES = "realm-settings-write-routes.conf"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
API = "/api/v1/realm"
WEB = "/json/realm"


def settings_environment(stage: Path) -> dict[str, str]:
    return {CONFIG: next(iter(key_cache_environment(stage).values()))}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.cache import cache_get, user_profile_by_id_cache_key
    from zerver.models import ArchivedAttachment, Attachment, Realm, RealmAuditLog
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.users import active_user_ids, get_user_profile_by_id

    realm = admin.user.realm
    client = get_client("website")
    recipients = set(active_user_ids(realm.id))
    fields = [
        "allow_message_editing",
        "default_avatar_source",
        "default_code_block_language",
        "digest_weekday",
        "emails_restricted_to_domains",
        "enable_read_receipts",
        "enable_spectator_access",
        "expire_saved_messages",
        "gif_rating_policy",
        "media_preview_size",
        "name",
        "require_e2ee_push_notifications",
        "welcome_message_custom_text",
    ]
    originals = {name: getattr(realm, name) for name in fields}
    plan = realm.plan_type
    audit_ids: list[int] = []
    cache_key = user_profile_by_id_cache_key(member.id)
    errors: list[dict[str, object]] = []
    charges = dict.fromkeys(counters, 0)
    attachment_fields = dict(
        realm=realm,
        owner=member.user,
        file_name="fixture.txt",
        size=5,
        content_type="text/plain",
        is_web_public=True,
    )
    attachments = Attachment.objects
    archived_attachments = ArchivedAttachment.objects
    live = attachments.create(
        path_id=f"{realm.id}/stage-three-settings/live.txt", **attachment_fields
    )
    archive = archived_attachments.create(
        id=live.id, path_id=f"{realm.id}/stage-three-settings/archive.txt", **attachment_fields
    )

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("PATCH", admin.host, FORM, API)[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        values: dict[str, bool | int | str],
        *,
        alias: str = API,
        actor: Actor = admin,
        status: int = 200,
        extra: bool = False,
    ) -> float:
        original = {key: getattr(realm, key) for key in values}
        changed = {
            key: values[key] for key in fields if key in values and original[key] != values[key]
        }
        assert {
            key: getattr(get_user_profile_by_id(member.id).realm, key) for key in values
        } == original
        assert cache_get(cache_key) is not None
        counter = counters[actor.id]
        before = counter.sample()
        headers = actor.basic if alias == API else actor.web
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            "PATCH",
            actor.host,
            {**headers, **FORM},
            f"{alias}?client=website" + ("&extra=1" if extra else ""),
            body=urlencode(
                {
                    key: value if isinstance(value, str) else json.dumps(value)
                    for key, value in values.items()
                }
            ),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        body = json.loads(response[1])
        counter.record_allowed(before, response, alias, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id, client_id=client.id, query="update_realm", since=since, label=alias
        )
        if status != 200:
            errors.append(body)
            events.assert_empty()
            realm.refresh_from_db()
            assert {key: getattr(realm, key) for key in original} == original
            return elapsed
        expected: dict[str, object] = {
            "result": "success",
            "msg": "",
            **{
                key: "updated" if isinstance(value, str) else value
                for key, value in changed.items()
            },
        }
        if extra:
            expected["ignored_parameters_unsupported"] = ["extra"]
        assert body == expected
        if changed:
            assert cache_get(cache_key) is None
        realm.refresh_from_db()
        assert {key: getattr(realm, key) for key in values} == values
        for key, value in changed.items():
            audit = RealmAuditLog.objects.filter(
                realm=realm,
                event_type=AuditLogEventType.REALM_PROPERTY_CHANGED,
                extra_data__property=key,
            ).latest("id")
            audit_ids.append(audit.id)
            assert audit.acting_user_id == actor.id
            assert audit.extra_data == {"1": original[key], "2": value, "property": key}
            notice = events.next()
            users = notice["users"]
            assert isinstance(users, list)
            assert set(users) == recipients
            event: dict[str, object]
            if key == "allow_message_editing":
                event = {
                    "type": "realm",
                    "op": "update_dict",
                    "property": "default",
                    "data": {key: value},
                }
            else:
                event = {"type": "realm", "op": "update", "property": key, "value": value}
            assert notice["event"] == event
            events.count += 1
        events.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        for name, value in originals.items():
            setattr(realm, name, value)
        realm.allow_message_editing = False
        realm.enable_read_receipts = False
        realm.enable_spectator_access = False
        realm.save(update_fields=fields)
        live.is_web_public = True
        archive.is_web_public = True
        live.save(update_fields=["is_web_public"])
        archive.save(update_fields=["is_web_public"])
        request(fallback, {"enable_read_receipts": True}, actor=member, status=400)
        timings = [request(upstream, {"enable_read_receipts": True, "allow_message_editing": True})]
        request(upstream, {"enable_read_receipts": True}, alias=WEB)
        timings.append(request(upstream, {"enable_spectator_access": True}, alias=WEB))
        assert attachments.values_list("is_web_public", flat=True).get(id=live.id) is None
        assert (
            archived_attachments.values_list("is_web_public", flat=True).get(id=archive.id) is None
        )
        timings.append(request(upstream, {"enable_spectator_access": False}))
        realm.plan_type = Realm.PLAN_TYPE_LIMITED
        realm.save(update_fields=["plan_type"])
        request(fallback, {"enable_spectator_access": True}, status=400)
        realm.plan_type = plan
        realm.save(update_fields=["plan_type"])
        request(fallback, {"enable_read_receipts": False}, alias=WEB, extra=True)
        scalar_values: dict[str, bool | int | str] = {
            "name": "مرحله سه",
            "digest_weekday": 4,
            "gif_rating_policy": 3,
            "media_preview_size": 200,
            "default_code_block_language": "python",
            "require_e2ee_push_notifications": True,
            "welcome_message_custom_text": "مرحله سه",
        }
        timings.append(request(upstream, scalar_values, alias=WEB))
        request(upstream, scalar_values)
        request(upstream, {"default_avatar_source": "G", "expire_saved_messages": True})
        request(
            fallback, {"digest_weekday": 12, "name": "Unapplied invalid combination"}, status=400
        )
        request(fallback, {"emails_restricted_to_domains": True}, status=400)
        timings.extend(
            request(upstream, {"allow_message_editing": index % 2 == 0}) for index in range(4)
        )
        return median(timings[1:])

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
        request(proxy.django_address, {"enable_read_receipts": True}, alias=WEB)
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} realm settings TLS requests, {activity.count} quota charges and activities, {events.count} ordered realm events and audits"
        )
        print(f"Median realm settings update: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        RealmAuditLog.objects.filter(id__in=audit_ids).delete()
        for name, value in originals.items():
            setattr(realm, name, value)
        realm.plan_type = plan
        realm.save(update_fields=[*fields, "plan_type"])
        live.delete()
        archive.delete()

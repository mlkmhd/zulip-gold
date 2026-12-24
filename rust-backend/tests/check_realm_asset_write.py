# ruff: noqa: INP001
"""Compare icon and logo resets, version counters and realm caches over TLS."""

from __future__ import annotations

import json
from copy import copy
from pathlib import Path
from statistics import median
from time import perf_counter, time

from check_draft_workflow import Actor, Events
from django.conf import settings
from django.core.cache import cache
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_REALM_ASSET_CACHE_MANIFEST"
MAP = "realm-asset-write-map.conf"
ROUTES = "realm-assets-routes.conf"
OK = {"result": "success", "msg": ""}


def assets_environment(stage: Path) -> dict[str, str]:
    from zerver.lib.cache import KEY_PREFIX
    from zerver.lib.realm_icon import realm_icon_url
    from zerver.lib.realm_logo import get_realm_logo_url
    from zerver.lib.upload import get_upload_backend
    from zerver.models import Realm

    realm = copy(Realm.objects.get(string_id="zulip"))
    realm.icon_source = Realm.ICON_FROM_GRAVATAR
    realm.logo_source = Realm.LOGO_DEFAULT
    sample = cache.make_key(f"{KEY_PREFIX}user_profile_by_id:0")
    manifest = stage / "realm-asset-cache.json"
    manifest.touch(mode=0o600)
    manifest.write_text(
        json.dumps(
            {
                "address": settings.CACHES["default"]["LOCATION"],
                "key_prefixes": [sample.removesuffix("user_profile_by_id:0")],
                "cross_realm_bot_emails": sorted(settings.CROSS_REALM_BOT_EMAILS),
            }
        )
    )
    policy = stage / "realm-asset-policy.json"
    policy.write_text(
        json.dumps(
            {
                "enable_gravatar": settings.ENABLE_GRAVATAR,
                "default_icon_url": realm_icon_url(realm),
                "default_logo_url": get_realm_logo_url(realm, False),
                "public_upload_base": get_upload_backend().get_public_upload_root_url(),
            }
        )
    )
    return {CONFIG: str(manifest), "ZULIP_RUST_REALM_ASSET_POLICY": str(policy)}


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
    from zerver.lib.realm_icon import realm_icon_url
    from zerver.lib.realm_logo import get_realm_logo_url
    from zerver.models import Realm, RealmAuditLog
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.users import active_user_ids, get_user_profile_by_id

    realm = admin.user.realm
    client = get_client("website")
    recipients = set(active_user_ids(realm.id))
    fields = [
        "icon_source",
        "icon_version",
        "logo_source",
        "logo_version",
        "night_logo_source",
        "night_logo_version",
    ]
    original = {key: getattr(realm, key) for key in fields}
    audit_ids: list[int] = []
    charges = dict.fromkeys(counters, 0)
    errors: list[dict[str, object]] = []
    cache_key = user_profile_by_id_cache_key(member.id)

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("DELETE", admin.host, {}, "/api/v1/realm/icon")[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        upstream: str,
        *,
        night: bool | None = None,
        web: bool = False,
        actor: Actor = admin,
        status: int = 200,
    ) -> float:
        prefix = "/json" if web else "/api/v1"
        asset = "icon" if night is None else "logo"
        variant = "night_logo" if night else asset
        extra = "" if night is None else "&night=" + json.dumps(night)
        route = f"{prefix}/realm/{asset}?client=website&extra=1{extra}"
        headers = actor.web if web else actor.basic
        counter = counters[actor.id]
        before = counter.sample()
        version = getattr(realm, variant + "_version")
        assert getattr(get_user_profile_by_id(member.id).realm, variant + "_version") == version
        assert cache_get(cache_key) is not None
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe("DELETE", actor.host, headers, route)
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1], route)
        reply = json.loads(response[1])
        counter.record_allowed(before, response, route, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query=f"delete_{asset}_backend",
            since=since,
            label=route,
        )
        if status != 200:
            errors.append(reply)
            events.assert_empty()
            return elapsed
        assert cache_get(cache_key) is None
        realm.refresh_from_db()
        assert getattr(realm, variant + "_version") == version + 1
        if night is None:
            source = Realm.ICON_FROM_GRAVATAR
            url = realm_icon_url(realm)
            audit_type = AuditLogEventType.REALM_ICON_SOURCE_CHANGED
            audit_data = {"icon_source": source, "icon_version": version + 1}
            assert reply == OK | {"icon_url": url}
        else:
            source = Realm.LOGO_DEFAULT
            url = get_realm_logo_url(realm, night)
            audit_type = AuditLogEventType.REALM_LOGO_CHANGED
            audit_data = {}
            assert reply == OK | {"ignored_parameters_unsupported": ["extra"]}
        assert getattr(realm, variant + "_source") == source
        audit = RealmAuditLog.objects.filter(realm=realm, event_type=audit_type).latest("id")
        audit_ids.append(audit.id)
        assert audit.extra_data == audit_data and audit.acting_user_id == actor.id
        notice = events.next()
        users = notice["users"]
        assert isinstance(users, list)
        assert set(users) == recipients
        assert notice["event"] == {
            "type": "realm",
            "op": "update_dict",
            "property": variant,
            "data": {variant + "_source": source, variant + "_url": url},
        }
        events.count += 1
        events.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str) -> float:
        realm.icon_source = Realm.ICON_UPLOADED
        realm.logo_source = Realm.LOGO_UPLOADED
        realm.night_logo_source = Realm.LOGO_UPLOADED
        realm.save(update_fields=["icon_source", "logo_source", "night_logo_source"])
        request(fallback, actor=member, status=400)
        samples = [request(upstream), request(upstream, web=True)]
        samples.append(request(upstream, night=False, web=True))
        samples.append(request(upstream, night=True))
        samples.append(request(upstream, night=True, web=True))
        return median(samples[1:])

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
        request(proxy.django_address, night=True, web=True)
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} realm asset reset TLS requests, {activity.count} quota charges and activities, {events.count} ordered realm events and audits"
        )
        print(f"Median realm asset reset: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        RealmAuditLog.objects.filter(id__in=audit_ids).delete()
        for key, value in original.items():
            setattr(realm, key, value)
        realm.save(update_fields=fields)

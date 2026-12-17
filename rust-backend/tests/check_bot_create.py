# ruff: noqa: INP001
"""Compare generic bot creation and ordered owner events in a private realm."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from check_user_settings_writes import CACHE_FLAG
from check_user_settings_writes import cache_environment as profile_environment
from django.conf import settings
from django.templatetags.static import static
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_BOT_CREATE_CONFIG"
MAP = "bot-create-map.conf"
ROUTES = "bot-reads-routes.conf"
FORM = {"Content-Type": "application/x-www-form-urlencoded", "Accept-Language": "en"}
SHORT_NAME = "stage-three-rehearsal"
FULL_NAME = "Synthetic Generic Bot"
FIELDS = {"bot_type": "1", "full_name": FULL_NAME, "short_name": SHORT_NAME}


def bot_creation_environment(stage: Path) -> dict[str, str]:
    from zerver.models import Realm, UserBaseSettings, UserProfile

    cache = profile_environment(stage)
    realm = Realm.objects.get(string_id="zulip")
    defaults = UserProfile()
    config = stage / "bot-creation.json"
    config.touch(mode=0o600)
    config.write_text(
        json.dumps(
            {
                "bot_domains": {realm.id: realm.get_bot_domain()},
                "default_avatar_uri": settings.DEFAULT_AVATAR_URI
                or static("images/default-avatar.png"),
                "gravatar_enabled": settings.ENABLE_GRAVATAR,
                "gravatar_realm_overrides": settings.GRAVATAR_REALM_OVERRIDE,
                "system_bot_emails": list(settings.CROSS_REALM_BOT_EMAILS),
                "default_properties": {
                    name: getattr(defaults, name) for name in UserBaseSettings.property_types
                },
                "profile_cache_manifest": cache[CACHE_FLAG],
                "billing_enabled": False,
            }
        )
    )
    return {CONFIG: str(config)}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.cache import flush_realm
    from zerver.models import NamedUserGroup, Realm, RealmAuditLog, UserBaseSettings
    from zerver.models.clients import get_client
    from zerver.models.users import UserProfile

    realm = member.user.realm
    realm_row = Realm.objects.filter(id=realm.id)
    updates = {
        "can_create_bots_group_id": NamedUserGroup.objects.get(realm=realm, name="role:members").id,
        "default_avatar_source": UserProfile.AVATAR_FROM_GRAVATAR,
        "default_language": "en",
        "waiting_period_threshold": 0,
        "require_unique_names": False,
    }
    previous = realm_row.values(*updates).get()
    bot_email = f"{SHORT_NAME}-bot@{realm.get_bot_domain()}"
    new_bots = UserProfile.objects.filter(realm=realm, delivery_email=bot_email)
    assert not new_bots.exists()
    counter = counters[member.id]
    website = get_client("website")
    expected_requests = 0

    def ready(upstream: str) -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            response, observed = proxy.observe(
                "POST", admin.host, FORM, "/api/v1/bots", body=urlencode(FIELDS)
            )
            consecutive = consecutive + 1 if (response[0], observed) == (401, upstream) else 0
            return consecutive >= 3

        wait_until(serving, timeout=30)

    def multipart(fields: dict[str, str]) -> tuple[dict[str, str], bytes]:
        boundary = "private-bot-rehearsal-boundary"
        body = (
            "".join(
                f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n'
                for name, value in fields.items()
            )
            + f"--{boundary}--\r\n"
        )
        return {"Content-Type": f"multipart/form-data; boundary={boundary}"}, body.encode()

    def post(upstream: str, web: bool, *, status: int = 200) -> tuple[float, dict[str, object]]:
        nonlocal expected_requests
        path = ("/json" if web else "/api/v1") + "/bots?client=website&extra=1"
        fields = {**FIELDS, "default_all_public_streams": json.dumps(web)}
        headers = {**(member.web if web else member.basic), **FORM}
        body: str | bytes = urlencode(fields)
        if web:
            multipart_headers, body = multipart(
                {**fields, "csrfmiddlewaretoken": member.web["X-CSRFToken"]}
            )
            headers.pop("X-CSRFToken")
            headers.update(multipart_headers)
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, observed = proxy.observe("POST", member.host, headers, path, body=body)
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], observed) == (status, upstream), (response[0], observed)
        counter.record_allowed(before, response, path, status=status)
        expected_requests += 1
        activity.expect(
            user_id=member.id,
            client_id=website.id,
            query="add_bot_backend",
            since=since,
            label=path,
        )
        activity.assert_empty()
        return elapsed, json.loads(response[1])

    def create(upstream: str, web: bool) -> tuple[float, list[object]]:
        elapsed, body = post(upstream, web)
        bot = new_bots.get()
        assert (bot.is_bot, bot.bot_type, bot.bot_owner_id, bot.has_usable_password()) == (
            True,
            1,
            member.id,
            False,
        )
        assert bot.tos_version is None and bot.default_all_public_streams == web
        assert body.pop("api_key") == bot.api_key
        assert body.pop("user_id") == bot.id
        assert body["default_sending_stream"] is body["default_events_register_stream"] is None
        groups = list(
            bot.direct_groups.filter(named_user_group__is_system_group=True)
            .order_by("id")
            .values_list("id", flat=True)
        )
        assert len(groups) == 2
        audits = [
            (int(row.event_type), row.extra_data, row.modified_user_group_id, row.acting_user_id)
            for row in RealmAuditLog.objects.filter(modified_user=bot).order_by("id")
        ]
        assert len(audits) == 3
        packets = [events.next() for _ in range(4)]
        assert [packet["event"]["type"] for packet in packets] == [
            "realm_user",
            "user_group",
            "user_group",
            "realm_bot",
        ]
        target = packets[0]["event"]["person"]
        assert target["user_id"] == bot.id
        assert target["avatar_url"] == body["avatar_url"]
        target["user_id"] = 0
        target["date_joined"] = ""
        for packet in packets:
            packet["users"] = sorted(0 if id == bot.id else id for id in packet["users"])
        for packet in packets[1:3]:
            assert packet["event"]["user_ids"] == [bot.id]
            packet["event"]["user_ids"] = [0]
        assert packets[3]["event"]["bot"]["user_id"] == bot.id
        packets[3]["event"]["bot"]["user_id"] = 0
        assert packets[3]["event"]["bot"]["services"] == []
        events.assert_empty()
        profile = {name: getattr(bot, name) for name in UserBaseSettings.property_types}
        return elapsed, [body, groups, audits, packets, profile]

    def reset() -> None:
        RealmAuditLog.objects.filter(modified_user__in=new_bots).delete()
        new_bots.delete()

    try:
        realm_row.update(**updates)
        flush_realm(instance=realm)
        ready(proxy.django_address)
        reference = [create(proxy.django_address, web=False)]
        reset()
        reference.append(create(proxy.django_address, web=True))
        reset()
        samples = []
        with rust_http_service(environment) as port:
            rust = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(rust)
            for web, (_, expected) in zip((False, True), reference, strict=True):
                elapsed, actual = create(rust, web=web)
                assert actual == expected, [
                    (i, a, e)
                    for i, (a, e) in enumerate(zip(actual, expected, strict=True))
                    if a != e
                ]
                samples.append(elapsed)
                _, duplicate = post(f"{rust} : {proxy.django_address}", web=web, status=400)
                assert duplicate["result"] == "error"
                assert new_bots.count() == 1
                events.assert_empty()
                reset()
            nobody = NamedUserGroup.objects.get(realm=realm, name="role:nobody")
            realm_row.update(can_create_bots_group=nobody)
            flush_realm(instance=realm)
            _, denied = post(f"{rust} : {proxy.django_address}", web=True, status=400)
            assert denied["msg"] == "Insufficient permission"
            assert not new_bots.exists()
            events.assert_empty()
            realm_row.update(**updates)
            flush_realm(instance=realm)
            proxy.disable_route(ROUTES)
            ready(proxy.django_address)
            create(proxy.django_address, web=True)
        counter.verify_total(expected_requests)
        print(f"{expected_requests} TLS bot creation requests with exact quota and activity")
        print(
            f"Median bot creation: Django {median(sample for sample, _ in reference):.2f} ms, Rust {median(samples):.2f} ms"
        )
    finally:
        reset()
        realm_row.update(**previous)
        flush_realm(instance=realm)

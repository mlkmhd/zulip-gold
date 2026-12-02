# ruff: noqa: INP001
"""Capture actual directory visibility from one disposable Django database."""

import json
import os
import socket
from base64 import b64encode
from pathlib import Path

import django
from django.conf import settings
from django.test import Client, override_settings
from read_proxy_fixture import validate_fixture, validate_local_root


def main() -> None:
    root = Path(os.environ["ZULGOLD_FIXTURE_ROOT"]).resolve(strict=True)
    validate_local_root(root)
    assert socket.if_nameindex() == [(1, "lo")]
    django.setup()
    validate_fixture(root)
    from zerver.models import NamedUserGroup, Realm, Stream, Subscription, UserProfile

    realm = Realm.objects.get(string_id="zulip")
    users = UserProfile.objects.filter(realm=realm)
    owner = users.get(delivery_email="desdemona@zulip.com")
    member = users.get(delivery_email="hamlet@zulip.com")
    guest = users.get(delivery_email="polonius@zulip.com")
    inactive = users.get(delivery_email="cordelia@zulip.com")
    bot = users.get(delivery_email="default-bot@zulip.com")
    foreign = UserProfile.objects.filter(realm__string_id="zephyr").first()
    assert foreign is not None
    users.filter(id=inactive.id).update(is_active=False)
    members = NamedUserGroup.objects.get(realm=realm, name="role:members", is_system_group=True)
    Realm.objects.filter(id=realm.id).update(can_access_all_users_group_id=members.id)
    Subscription.objects.filter(user_profile=guest).update(active=False)
    stream = Stream.objects.filter(realm=realm, deactivated=False).first()
    assert stream is not None
    for actor in (guest, member):
        Subscription.objects.update_or_create(
            user_profile=actor,
            recipient_id=stream.recipient_id,
            defaults={"active": True, "is_user_active": True},
        )
    Subscription.objects.filter(user_profile=inactive, recipient_id=stream.recipient_id).update(
        active=False
    )
    from scripts.lib.zulip_tools import get_tzdata_zi
    from zerver.management.commands.export_rust_alert_word_cache import lowercase_tables

    runtime = root / "directory-avatar-policy"
    runtime.mkdir(mode=0o700)
    (runtime / "static").mkdir(mode=0o700)
    with get_tzdata_zi() as tzdata:
        zone = tzdata.read()
    files = {
        "policy.json": json.dumps(
            {
                "system_bot_emails": sorted(settings.CROSS_REALM_BOT_EMAILS),
                "welcome_email": settings.WELCOME_BOT,
                "notification_email": settings.NOTIFICATION_BOT,
                "gateway_email": settings.EMAIL_GATEWAY_BOT,
                "gravatar_enabled": True,
                "gravatar_overrides": {},
                "default_avatar_uri": None,
                "static_url": settings.STATIC_URL,
                "upload": {"kind": "local"},
            }
        ),
        "staticfiles.json": json.dumps({"version": "1.1", "paths": {}, "hash": "fixture"}),
        "lowercase.json": json.dumps(lowercase_tables()),
        "tzdata.zi": zone,
        "avatar-salt": settings.AVATAR_SALT,
    }
    for name, value in files.items():
        path = runtime / name
        path.write_text(value)
        path.chmod(0o600)
    cases = []
    for label, actor, partial, selector in (
        ("member-full", member, False, None),
        ("member-partial", member, True, None),
        ("guest-full", guest, False, None),
        ("guest-partial", guest, True, None),
        ("guest-selected", guest, True, [inactive.id, bot.id, member.id, member.id, foreign.id]),
        ("explicit-empty", owner, False, []),
        ("explicit-ids-override-partial", owner, True, [inactive.id, guest.id, foreign.id]),
    ):
        query = {"include_custom_profile_fields": "true", "client_gravatar": "false"}
        if selector is not None:
            query["user_ids"] = json.dumps(selector)
        token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
        with override_settings(
            PARTIAL_USERS=partial,
            ENABLE_GRAVATAR=True,
            GRAVATAR_REALM_OVERRIDE={},
            DEFAULT_AVATAR_URI=None,
        ):
            response = Client().get(
                "/api/v1/users",
                query,
                headers={"Host": actor.realm.host, "Authorization": f"Basic {token}"},
            )
        assert response.status_code == 200
        ids = sorted(row["user_id"] for row in response.json()["members"])
        if label == "member-full":
            assert inactive.id in ids and foreign.id not in ids
        if label == "guest-full":
            assert member.id in ids and bot.id in ids and inactive.id not in ids
        if label == "guest-partial":
            assert guest.id in ids and bot.id in ids and member.id not in ids
        if label == "guest-selected":
            assert ids == sorted((member.id, bot.id))
        if label == "explicit-ids-override-partial":
            assert ids == sorted((inactive.id, guest.id))
        cases.append(
            {
                "label": label,
                "actor": actor.id,
                "realm": realm.id,
                "partial": partial,
                "selector": selector,
                "expected": ids,
                "cards": sorted(response.json()["members"], key=lambda row: row["user_id"]),
            }
        )
    (root / "directory-selection.json").write_text(json.dumps(cases))

    other = Realm.objects.get(string_id="zephyr")
    owner_role = realm.plan_type
    assert owner_role != Realm.PLAN_TYPE_LIMITED
    Realm.objects.filter(id__in=[realm.id, other.id]).update(enable_spectator_access=True)
    Stream.objects.filter(realm=other).update(is_web_public=False)
    Stream.objects.filter(id=stream.id).update(
        is_web_public=True,
        invite_only=False,
        history_public_to_subscribers=True,
    )
    spectator = []
    for label, scope, public_enabled, partial, selector in (
        ("public-full", realm, True, False, None),
        ("public-bots-only", realm, True, True, None),
        ("public-requested", realm, True, True, [inactive.id, bot.id, foreign.id]),
        ("public-empty", realm, True, False, []),
        ("global-disabled", realm, False, False, None),
        ("no-public-stream", other, True, False, None),
    ):
        query = {"include_custom_profile_fields": "true", "client_gravatar": "false"}
        if selector is not None:
            query["user_ids"] = json.dumps(selector)
        with override_settings(
            PARTIAL_USERS=partial,
            WEB_PUBLIC_STREAMS_ENABLED=public_enabled,
            ENABLE_GRAVATAR=True,
            GRAVATAR_REALM_OVERRIDE={},
            DEFAULT_AVATAR_URI=None,
        ):
            response = Client().get("/json/users", query, headers={"Host": scope.host})
            blocked = Client().get("/api/v1/users", query, headers={"Host": scope.host})
        assert blocked.status_code == 401, (label, blocked.status_code)
        expected = None
        if label in ("global-disabled", "no-public-stream"):
            assert response.status_code in (400, 401, 403), (label, response.status_code)
        else:
            assert response.status_code == 200, (label, response.status_code)
            members = response.json()["members"]
            for row in members:
                assert row["delivery_email"] is None and "timezone" not in row
                assert len(row["date_joined"]) == 10 and "profile_data" not in row
            expected = sorted(row["user_id"] for row in members)
            if label == "public-bots-only":
                assert bot.id in expected and inactive.id not in expected
        spectator.append(
            {
                "label": label,
                "realm": scope.id,
                "public_enabled": public_enabled,
                "partial": partial,
                "selector": selector,
                "expected": expected,
                "cards": sorted(response.json()["members"], key=lambda row: row["user_id"])
                if expected is not None
                else None,
            }
        )
    (root / "directory-spectator.json").write_text(json.dumps(spectator))

    token = b64encode(f"{owner.delivery_email}:{owner.api_key}".encode()).decode()
    option_cases = []
    for case_number, raw in enumerate(
        (
            None,
            "[]",
            json.dumps([member.id, member.id, inactive.id]),
            json.dumps([member.id, 2147483648, -2147483649, 2**64]),
            "null",
            "{}",
            "bad",
            "[1,true]",
            '["1"]',
            "[1.0]",
        )
    ):
        query = {"user_ids": raw} if raw is not None else {}
        response = Client().get(
            "/api/v1/users",
            query,
            headers={"Host": owner.realm.host, "Authorization": f"Basic {token}"},
        )
        result = response.json()
        expected = (
            sorted(row["user_id"] for row in result["members"])
            if response.status_code == 200
            else result["msg"]
        )
        option_cases.append(
            {
                "case": case_number,
                "actor": owner.id,
                "realm": realm.id,
                "query": raw,
                "expected": expected,
            }
        )
    (root / "directory-option-cases.json").write_text(json.dumps(option_cases))

    wire = []
    for case in cases + spectator:
        is_spectator = "actor" not in case
        realm_scope = Realm.objects.get(id=case["realm"])
        client = Client()
        credentials = {}
        if not is_spectator:
            actor = users.get(id=case["actor"])
            token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
            credentials = {"Authorization": f"Basic {token}"}
        params = {
            "client_gravatar": "false",
            "include_custom_profile_fields": "true",
            "z": "ignored",
        }
        if case["selector"] is not None:
            params["user_ids"] = json.dumps(case["selector"])
        from urllib.parse import urlencode

        loc = "/json/users" if is_spectator else "/api/v1/users"
        path = loc + "?" + urlencode(params)
        public = case.get("public_enabled", True)
        with override_settings(
            PARTIAL_USERS=case["partial"],
            WEB_PUBLIC_STREAMS_ENABLED=public,
            ENABLE_GRAVATAR=True,
            GRAVATAR_REALM_OVERRIDE={},
            DEFAULT_AVATAR_URI=None,
        ):
            response = client.get(path, headers={"Host": realm_scope.host, **credentials})
            head = client.head(path, headers={"Host": realm_scope.host, **credentials})
        assert response.status_code == head.status_code and not head.content
        wire.append(
            {
                "path": path,
                "headers": credentials,
                "host": realm_scope.host,
                "partial": case["partial"],
                "label": case["label"],
                "viewer": case.get("actor"),
                "public": public,
                "status": response.status_code,
                "body": response.json(),
            }
        )
    member_api = next(case for case in cases if case["label"] == "member-full")
    for suffix in ("", "?user_ids=[1,true]", "?user_ids={}", "?user_ids=bad"):
        actor = users.get(id=member_api["actor"])
        client = Client()
        client.force_login(actor)
        cookie = {
            "Cookie": f"{settings.SESSION_COOKIE_NAME}={client.cookies[settings.SESSION_COOKIE_NAME].value}"
        }
        path = "/json/users" + suffix
        response = client.get(path, headers={"Host": actor.realm.host})
        assert response.status_code == (400 if suffix else 200)
        wire.append(
            {
                "path": path,
                "headers": cookie,
                "host": actor.realm.host,
                "partial": False,
                "public": True,
                "label": "member-session" if not suffix else "invalid-session",
                "viewer": actor.id,
                "status": response.status_code,
                "body": response.json(),
            }
        )
    (root / "directory-http.json").write_text(
        json.dumps(
            {
                "external_host": settings.EXTERNAL_HOST,
                "session_cookie": settings.SESSION_COOKIE_NAME,
                "csrf_cookie": settings.CSRF_COOKIE_NAME,
                "auth_backends": settings.AUTHENTICATION_BACKENDS,
                "cases": wire,
            }
        )
    )
    (root / "directory-fixture-signing").write_text(settings.SECRET_KEY)


if __name__ == "__main__":
    main()

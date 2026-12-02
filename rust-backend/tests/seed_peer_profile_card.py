# ruff: noqa: INP001
"""Record Django cards for synthetic, authorized users only."""

import json
import os
import socket
import sys
import unicodedata
from base64 import b64encode
from pathlib import Path
from urllib.parse import quote

import django
from django.conf import settings
from django.test import Client, override_settings
from read_proxy_fixture import validate_fixture, validate_local_root


def main() -> None:
    root = Path(os.environ["ZULGOLD_FIXTURE_ROOT"]).resolve(strict=True)
    validate_local_root(root)
    assert socket.if_nameindex() == [(1, "lo")]
    django.setup()
    from zerver.lib.users import (
        _prepare_user_row_presentation,
        get_custom_profile_field_values,
        user_profile_to_user_row,
    )
    from zerver.models import (
        CustomProfileField,
        CustomProfileFieldValue,
        NamedUserGroup,
        Realm,
        Stream,
        Subscription,
        UserProfile,
    )

    validate_fixture(root)
    realm = Realm.objects.get(string_id="zulip")
    users = UserProfile.objects.filter(realm=realm)
    administrator = users.get(delivery_email="desdemona@zulip.com")
    member = users.get(delivery_email="hamlet@zulip.com")
    target = users.get(delivery_email="cordelia@zulip.com")
    bot = users.get(delivery_email="default-bot@zulip.com")
    assert administrator.is_realm_admin and not member.is_realm_admin
    assert target.is_active and bot.is_bot
    CustomProfileFieldValue.objects.filter(user_profile=target).delete()
    for field_type, name, value, rendered in (
        (CustomProfileField.SHORT_TEXT, "Synthetic peer text", "زولیپ", "<p>زولیپ</p>"),
        (CustomProfileField.DATE, "Synthetic peer date", "2026-12-02", ""),
    ):
        field = CustomProfileField.objects.create(
            realm=realm,
            field_type=field_type,
            name=name,
        )
        CustomProfileFieldValue.objects.create(
            field=field,
            user_profile=target,
            value=value,
            rendered_value=rendered,
        )
    cases = []
    transitions = (
        ("public-client", member, target, True, True, False, False, True),
        ("public-server", member, target, True, False, False, False, False),
        ("hidden-member", member, target, False, True, False, False, True),
        ("hidden-admin", administrator, target, False, True, False, False, True),
        ("hidden-self", target, target, False, True, False, False, False),
        ("inactive", member, target, False, True, True, False, True),
        ("deleted", member, target, False, False, True, True, False),
        ("bot", administrator, bot, True, False, False, False, True),
    )
    for label, actor, peer, public, gravatar, inactive, deleted, custom in transitions:
        visibility = (
            UserProfile.EMAIL_ADDRESS_VISIBILITY_EVERYONE
            if public
            else UserProfile.EMAIL_ADDRESS_VISIBILITY_ADMINS
        )
        users.filter(id=peer.id).update(
            email_address_visibility=visibility,
            is_active=not inactive,
            is_deleted=deleted,
        )
        peer.refresh_from_db()
        fields = None
        if custom:
            fields = get_custom_profile_field_values(
                CustomProfileFieldValue.objects.filter(user_profile=peer).select_related("field")
            ).get(peer.id, {})
        token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
        with override_settings(ENABLE_GRAVATAR=True):
            result = Client().get(
                f"/api/v1/users/{peer.id}",
                {
                    "client_gravatar": json.dumps(gravatar),
                    "include_custom_profile_fields": json.dumps(custom),
                },
                headers={"Host": actor.realm.host, "Authorization": f"Basic {token}"},
            )
            snap = _prepare_user_row_presentation(
                realm.id,
                actor,
                user_profile_to_user_row(peer),
                gravatar and public,
                False,
                fields,
            )
        assert result.status_code == 200 and result.json()["user"]["user_id"] == peer.id
        assert snap.avatar is not None
        facts = dict(snap._asdict())
        facts["avatar_url"] = facts.pop("avatar")[0]
        if facts["bot"] is not None:
            facts.update(
                zip(("bot_type", "is_system_bot", "bot_owner_id"), facts["bot"], strict=True)
            )
        del facts["bot"]
        cases.append({"label": label, "facts": facts, "expected": result.json()})
    cards = {case["label"]: case["expected"]["user"] for case in cases}
    assert cards["hidden-member"]["delivery_email"] is None
    assert cards["hidden-admin"]["delivery_email"] == cards["hidden-self"]["delivery_email"]
    assert cards["hidden-admin"]["delivery_email"] is not None
    assert cards["deleted"]["is_deleted"] is True
    assert not cards["inactive"]["is_active"]
    assert "profile_data" not in cards["bot"] and "bot_owner_id" in cards["bot"]
    assert len(cards["public-client"]["profile_data"]) == 2
    assert "profile_data" not in cards["public-server"]
    (root / "peer-profile-card.json").write_text(json.dumps(cases))

    users.filter(id=target.id).update(
        email_address_visibility=UserProfile.EMAIL_ADDRESS_VISIBILITY_ADMINS,
        is_active=True,
        is_deleted=False,
    )
    from scripts.lib.zulip_tools import get_tzdata_zi

    with get_tzdata_zi() as tzdata:
        (root / "peer-tzdata.zi").write_text(tzdata.read())
    from zerver.management.commands.export_rust_alert_word_cache import lowercase_tables

    runtime = root / "peer-avatar-policy"
    runtime.mkdir(mode=0o700)
    (runtime / "static").mkdir(mode=0o700)
    inputs = {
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
        "tzdata.zi": (root / "peer-tzdata.zi").read_text(),
        "avatar-salt": settings.AVATAR_SALT,
    }
    for name, value in inputs.items():
        path = runtime / name
        path.write_text(value)
        path.chmod(0o600)

    users.filter(id=target.id).update(avatar_source=UserProfile.AVATAR_FROM_GRAVATAR)
    users.filter(id=administrator.id).update(
        avatar_source=UserProfile.AVATAR_FROM_GRAVATAR,
        email_address_visibility=UserProfile.EMAIL_ADDRESS_VISIBILITY_EVERYONE,
    )
    guest = users.get(delivery_email="polonius@zulip.com")
    inactive = users.get(delivery_email="othello@zulip.com")
    foreign = UserProfile.objects.filter(realm__string_id="zephyr", is_bot=False).first()
    assert foreign is not None and guest.is_guest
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
    Subscription.objects.filter(user_profile=target, recipient_id=stream.recipient_id).update(
        active=False
    )
    Subscription.objects.filter(user_profile=inactive, recipient_id=stream.recipient_id).update(
        active=False
    )
    users.filter(id=member.id).update(
        email_address_visibility=UserProfile.EMAIL_ADDRESS_VISIBILITY_EVERYONE,
    )
    refs = []
    transports = []
    for label, actor, peer, custom, gravatar in (
        ("member-hidden", member, target, True, True),
        ("administrator-visible", administrator, target, True, True),
        ("self-visible", target, target, False, False),
        ("member-public-client", member, administrator, False, True),
        ("member-public-server", member, administrator, False, False),
        ("member-stored", administrator, member, False, True),
        ("bot", administrator, bot, True, False),
        ("guest-self", guest, guest, True, False),
        ("guest-bot", guest, bot, True, False),
        ("guest-shared-stream", guest, member, False, False),
        ("guest-private", guest, target, True, True),
        ("guest-inactive-private", guest, inactive, False, True),
        ("member-inactive", member, inactive, False, True),
        ("foreign", administrator, foreign, False, False),
        ("missing", administrator, None, False, False),
    ):
        target_id = peer.id if peer is not None else 2147483647
        token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
        with override_settings(
            ENABLE_GRAVATAR=True, GRAVATAR_REALM_OVERRIDE={}, DEFAULT_AVATAR_URI=None
        ):
            result = Client().get(
                f"/api/v1/users/{target_id}",
                {
                    "client_gravatar": json.dumps(gravatar),
                    "include_custom_profile_fields": json.dumps(custom),
                },
                headers={"Host": actor.realm.host, "Authorization": f"Basic {token}"},
            )
        expected_error = {
            "guest-private": "Insufficient permission",
            "guest-inactive-private": "Insufficient permission",
            "foreign": "No such user",
            "missing": "No such user",
        }.get(label)
        assert result.status_code == (400 if expected_error else 200), (label, result.status_code)
        if expected_error:
            assert result.json()["msg"] == expected_error
        api = Client()
        web = Client()
        web.force_login(actor)
        cookie = {
            "Cookie": f"{settings.SESSION_COOKIE_NAME}={web.cookies[settings.SESSION_COOKIE_NAME].value}"
        }
        auth = {"Authorization": f"Basic {token}"}
        for prefix, client, credentials in (("/api/v1", api, auth), ("/json", web, cookie)):
            path = f"{prefix}/users/{target_id}"
            query = f"client_gravatar={json.dumps(gravatar)}&include_custom_profile_fields={json.dumps(custom)}"
            if label == "member-public-client":
                query = "client_gravatar=false&" + query + "&z=ignored&a=ignored"
            path += "?" + query
            headers = {"Host": actor.realm.host, **(auth if client is api else {})}
            with override_settings(
                ENABLE_GRAVATAR=True, GRAVATAR_REALM_OVERRIDE={}, DEFAULT_AVATAR_URI=None
            ):
                response = client.get(path, headers=headers)
                head = client.head(path, headers=headers)
            assert (
                response.status_code == head.status_code == result.status_code and not head.content
            )
            payload = response.json()
            if label == "member-public-client":
                assert payload["ignored_parameters_unsupported"] == ["a", "z"]
                assert payload["user"]["avatar_url"] is None
            transports.append(
                {
                    "label": label,
                    "viewer": actor.id,
                    "path": path,
                    "headers": credentials,
                    "host": actor.realm.host,
                    "status": response.status_code,
                    "body": payload,
                }
            )
        refs.append(
            {
                "label": label,
                "actor": actor.id,
                "realm": realm.id,
                "target": target_id,
                "include_fields": custom,
                "client_gravatar": gravatar,
                "expected": result.json(),
            }
        )
    wire = {
        case["label"]: case["expected"]["user"]["avatar_url"]
        for case in refs
        if case["expected"]["result"] == "success"
    }
    assert wire["member-public-client"] is None
    assert wire["member-public-server"].startswith("https://secure.gravatar.com/avatar/")
    assert wire["member-hidden"].startswith("https://secure.gravatar.com/avatar/")
    assert wire["member-stored"].startswith("/user_avatars/")
    (root / "peer-profile-db.json").write_text(json.dumps(refs))
    actor = member
    authorization = {
        "Authorization": "Basic "
        + b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
    }
    for suffix in ("?client_gravatar=TRUE", "?include_custom_profile_fields=0"):
        path = f"/api/v1/users/{target.id}{suffix}"
        response = Client().get(path, headers={"Host": actor.realm.host, **authorization})
        assert response.status_code == 400
        transports.append(
            {
                "label": "invalid",
                "viewer": actor.id,
                "path": path,
                "headers": authorization,
                "host": actor.realm.host,
                "status": 400,
                "body": response.json(),
            }
        )
    (root / "peer-profile-http.json").write_text(
        json.dumps(
            {
                "external_host": settings.EXTERNAL_HOST,
                "session_cookie": settings.SESSION_COOKIE_NAME,
                "csrf_cookie": settings.CSRF_COOKIE_NAME,
                "auth_backends": settings.AUTHENTICATION_BACKENDS,
                "cases": transports,
            }
        )
    )
    (root / "peer-profile-fixture-signing").write_text(settings.SECRET_KEY)
    Subscription.objects.filter(
        user_profile=administrator, recipient_id=stream.recipient_id
    ).update(active=False)
    email_cases = []
    for label, actor, address, error in (
        ("public-casefold", member, administrator.delivery_email.upper(), None),
        ("public-stored-for-admin", administrator, member.delivery_email, None),
        ("public-stored-for-guest", guest, member.delivery_email, None),
        ("public-trim", member, " " + administrator.delivery_email + " ", None),
        ("hidden-for-member", member, target.delivery_email, "No such user"),
        ("visible-for-admin", administrator, target.delivery_email, None),
        ("self-lookup-has-no-bypass", target, target.delivery_email, "No such user"),
        ("foreign", administrator, foreign.delivery_email, "No such user"),
        ("absent", member, "absent-peer@example.invalid", "No such user"),
        (
            "guest-visible-but-no-access",
            guest,
            administrator.delivery_email,
            "Insufficient permission",
        ),
    ):
        token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
        with override_settings(
            ENABLE_GRAVATAR=True, GRAVATAR_REALM_OVERRIDE={}, DEFAULT_AVATAR_URI=None
        ):
            response = Client().get(
                f"/api/v1/users/{quote(address, safe='@')}?client_gravatar=false&include_custom_profile_fields=true",
                headers={"Host": actor.realm.host, "Authorization": f"Basic {token}"},
            )
        assert response.status_code == (400 if error else 200), (label, response.status_code)
        if error:
            assert response.json()["msg"] == error, (label, response.json()["msg"])
        email_cases.append(
            {
                "label": label,
                "actor": actor.id,
                "realm": realm.id,
                "target": address,
                "expected": response.json(),
            }
        )
    (root / "peer-profile-email.json").write_text(json.dumps(email_cases))

    from zerver.models.realms import get_fake_email_domain

    domain = get_fake_email_domain(realm.host)
    assert domain == "zulip.testserver"
    unicode_id = str(target.id).translate(str.maketrans("0123456789", "۰۱۲۳۴۵۶۷۸۹"))
    aliases = []
    for label, actor, address, error in (
        ("dummy-hidden-email", member, f"user{target.id}@{domain}", None),
        ("leading-zero", member, f"user00{target.id}@{domain}", None),
        ("unicode-decimal", member, f"user{unicode_id}@{domain}", None),
        ("compatible-tail", member, f"user{target.id}@{domain}.invalid", None),
        ("case-sensitive-prefix", member, f"USER{target.id}@{domain}", "No such user"),
        ("out-of-range", member, f"user2147483648@{domain}", "No such user"),
        ("foreign-domain", member, f"user{target.id}@zephyr.testserver", "No such user"),
        ("restricted-dummy", guest, f"user{target.id}@{domain}", "Insufficient permission"),
    ):
        token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
        with override_settings(
            ENABLE_GRAVATAR=True, GRAVATAR_REALM_OVERRIDE={}, DEFAULT_AVATAR_URI=None
        ):
            response = Client().get(
                f"/api/v1/users/{quote(address, safe='@')}?client_gravatar=false&include_custom_profile_fields=true",
                headers={"Host": actor.realm.host, "Authorization": f"Basic {token}"},
            )
        assert response.status_code == (400 if error else 200), (label, response.status_code)
        if error:
            assert response.json()["msg"] == error, (label, response.json()["msg"])
        else:
            assert response.json()["user"]["delivery_email"] is None
        aliases.append(
            {
                "label": label,
                "actor": actor.id,
                "realm": realm.id,
                "target": address,
                "expected": response.json(),
            }
        )
    digits = {
        chr(cp): digit
        for cp in range(128, sys.maxunicode + 1)
        if (digit := unicodedata.decimal(chr(cp), None)) is not None
    }
    (root / "peer-profile-dummy.json").write_text(json.dumps(aliases))
    email_policy = runtime / "email-policy.json"
    email_policy.write_text(
        json.dumps(
            {
                "format": 1,
                "domains": {realm.id: domain},
                "max_integer_digits": sys.get_int_max_str_digits(),
                "decimal_digits": digits,
            }
        )
    )
    email_policy.chmod(0o600)

    for case in email_cases + aliases:
        actor = users.get(id=case["actor"])
        token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
        auth = {"Authorization": f"Basic {token}"}
        api = Client()
        web = Client()
        web.force_login(actor)
        cookie = {
            "Cookie": f"{settings.SESSION_COOKIE_NAME}={web.cookies[settings.SESSION_COOKIE_NAME].value}"
        }
        for prefix, client, credentials in (("/api/v1", api, auth), ("/json", web, cookie)):
            path = f"{prefix}/users/{quote(case['target'], safe='@')}?client_gravatar=false&include_custom_profile_fields=true"
            headers = {"Host": actor.realm.host, **(auth if client is api else {})}
            with override_settings(
                ENABLE_GRAVATAR=True, GRAVATAR_REALM_OVERRIDE={}, DEFAULT_AVATAR_URI=None
            ):
                response = client.get(path, headers=headers)
                head = client.head(path, headers=headers)
            assert response.status_code == head.status_code and not head.content
            assert response.json() == case["expected"]
            transports.append(
                {
                    "label": case["label"],
                    "viewer": actor.id,
                    "path": path,
                    "headers": credentials,
                    "host": actor.realm.host,
                    "status": response.status_code,
                    "body": response.json(),
                    "email": True,
                }
            )
    fixture_path = root / "peer-profile-http.json"
    fixture = json.loads(fixture_path.read_text())
    fixture["cases"] = transports
    fixture_path.write_text(json.dumps(fixture))


if __name__ == "__main__":
    main()

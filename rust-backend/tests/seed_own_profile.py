# ruff: noqa: INP001
"""Capture the self-profile response in an owner-private synthetic fixture."""

from __future__ import annotations

import argparse
import json
import os
from base64 import b64encode
from datetime import datetime, timezone
from pathlib import Path
from unittest.mock import patch

import django
from django.conf import settings
from read_proxy_fixture import validate_fixture, validate_local_root, verify_private_database


def emit_reference(path: Path, *, native_wire: bool) -> None:
    from django.test import Client

    from zerver.actions.message_send import internal_send_private_message
    from zerver.lib.avatar import get_avatar_field
    from zerver.lib.timezone import canonicalize_timezone
    from zerver.models import CustomProfileField, CustomProfileFieldValue, UserProfile
    from zerver.models.users import is_cross_realm_bot_email
    from zerver.views import users as user_views

    members = UserProfile.objects.filter(realm__string_id="zulip", is_active=True)
    owner = members.get(delivery_email="desdemona@zulip.com")
    admin = members.get(delivery_email="iago@zulip.com")
    member = members.get(delivery_email="hamlet@zulip.com")
    guest = members.get(delivery_email="polonius@zulip.com")
    bot = members.get(delivery_email="default-bot@zulip.com")
    other = UserProfile.objects.filter(
        realm__string_id="zephyr", is_active=True, is_bot=False, role=UserProfile.ROLE_MEMBER
    ).first()
    assert other is not None and owner.is_realm_owner and admin.is_realm_admin
    assert guest.is_guest and bot.is_bot

    UserProfile.objects.filter(id=member.id).update(
        timezone="US/Eastern",
        avatar_source=UserProfile.AVATAR_FROM_GRAVATAR,
        date_joined=datetime(2020, 2, 29, 19, 30, 59, 999999, tzinfo=timezone.utc),
        email="hidden-self@testserver",
        email_address_visibility=UserProfile.EMAIL_ADDRESS_VISIBILITY_NOBODY,
    )
    member.refresh_from_db()
    UserProfile.objects.filter(id=other.id).update(avatar_source=UserProfile.AVATAR_FROM_USER)
    other.refresh_from_db()

    text = CustomProfileField.objects.create(
        realm=member.realm, name="Pilot short text", field_type=CustomProfileField.SHORT_TEXT
    )
    paragraph = CustomProfileField.objects.create(
        realm=member.realm, name="Pilot paragraph", field_type=CustomProfileField.PARAGRAPH
    )
    date = CustomProfileField.objects.create(
        realm=member.realm, name="Pilot date", field_type=CustomProfileField.DATE
    )
    foreign = CustomProfileField.objects.create(
        realm=other.realm, name="Other org text", field_type=CustomProfileField.SHORT_TEXT
    )
    CustomProfileFieldValue.objects.bulk_create(
        [
            CustomProfileFieldValue(
                user_profile=member, field=text, value="مثال", rendered_value="<p>مثال</p>"
            ),
            CustomProfileFieldValue(user_profile=member, field=paragraph, value="A paragraph."),
            CustomProfileFieldValue(
                user_profile=member, field=date, value="2025-02-01", rendered_value="unused"
            ),
            CustomProfileFieldValue(user_profile=other, field=foreign, value="Other realm"),
        ]
    )

    # Local test messages establish different maxima. No notification leaves the fixture.
    own_latest = internal_send_private_message(
        owner, member, "Synthetic self-profile fixture", disable_external_notifications=True
    )
    different_latest = internal_send_private_message(
        guest, admin, "Separate synthetic history", disable_external_notifications=True
    )
    assert own_latest is not None and different_latest is not None and different_latest > own_latest

    profiles = []
    transport_cases = []
    for user in (owner, admin, member, guest, bot, other):
        # Storage configuration remains Django-owned; do not take inputs from the response.
        avatar = get_avatar_field(
            user.id,
            user.realm_id,
            user.delivery_email,
            user.avatar_source,
            user.avatar_version,
            medium=False,
            client_gravatar=False,
        )
        assert avatar is not None
        avatar_kind = (
            "system_bot"
            if is_cross_realm_bot_email(user.delivery_email)
            else "stored"
            if user.avatar_source
            in {UserProfile.AVATAR_FROM_USER, UserProfile.AVATAR_FROM_JDENTICON}
            else "default"
        )
        timezone_name = canonicalize_timezone(user.timezone)
        for mode in ("basic", "session"):
            if user.is_bot and mode == "session":
                continue
            client = Client()
            headers = {"Host": user.realm.host}
            if mode == "basic":
                token = b64encode(f"{user.delivery_email}:{user.api_key}".encode()).decode()
                headers["Authorization"] = f"Basic {token}"
                url = "/api/v1/users/me"
            else:
                client.force_login(user)
                url = "/json/users/me"
            query = {"ignored_example": "1"}
            response = client.get(url, query, headers=headers)
            assert response.status_code == 200
            body = response.json()
            native_body = None
            if native_wire:
                with (
                    patch.dict(os.environ),
                    patch.object(
                        user_views,
                        "get_own_profile_with_rust",
                        wraps=user_views.get_own_profile_with_rust,
                    ) as native_profile,
                ):
                    del os.environ["ZULIP_RUST_OWN_PROFILE_PAYLOAD"]
                    native_response = client.get(url, query, headers=headers)
                native_profile.assert_called_once()
                assert native_response.status_code == 200
                assert native_response.headers["Content-Type"] == response.headers["Content-Type"]
                assert native_response.json() == body
                assert native_response.content != response.content
                native_body = native_response.content.decode("utf-8")
                with patch.dict(os.environ):
                    del os.environ["ZULIP_RUST_OWN_PROFILE_PAYLOAD"]
                    head = client.head(url, query, headers=headers)
                    foreign_host = (
                        other.realm.host if user.realm_id != other.realm_id else owner.realm.host
                    )
                header_keys = ("Content-Type", "Content-Language", "Cache-Control", "Vary")
                transport = (
                    {"Authorization": headers["Authorization"]}
                    if mode == "basic"
                    else {
                        "Cookie": f"{settings.SESSION_COOKIE_NAME}="
                        f"{client.cookies[settings.SESSION_COOKIE_NAME].value}"
                    }
                )
                with patch.dict(os.environ):
                    del os.environ["ZULIP_RUST_OWN_PROFILE_PAYLOAD"]
                    foreign_response = client.get(
                        url, query, headers={**headers, "Host": foreign_host}
                    )
                transport_cases.append(
                    {
                        "host": user.realm.host,
                        "route": url,
                        "transport": transport,
                        "body": native_body,
                        "head_status": head.status_code,
                        "get_headers": {
                            name.lower(): native_response.headers.get(name) for name in header_keys
                        },
                        "head_headers": {
                            name.lower(): head.headers.get(name) for name in header_keys
                        },
                        "foreign_host": foreign_host,
                        "foreign_status": foreign_response.status_code,
                    }
                )
            assert body.pop("result") == "success" and body.pop("msg") == ""
            assert "ignored_parameters_unsupported" not in body
            assert body["user_id"] == user.id and body["delivery_email"] == user.delivery_email
            assert body["avatar_url"] == avatar and body["timezone"] == timezone_name
            if user == member:
                assert timezone_name == "America/New_York"
                assert body["date_joined"] == "2020-02-29T19:30+00:00"
                assert body["email"] != body["delivery_email"]
                assert body["max_message_id"] == own_latest
                stored_fields = body["profile_data"]
                assert stored_fields[str(text.id)] == {
                    "value": "مثال",
                    "rendered_value": "<p>مثال</p>",
                }
                assert stored_fields[str(paragraph.id)] == {
                    "value": "A paragraph.",
                    "rendered_value": None,
                }
                assert stored_fields[str(date.id)] == {"value": "2025-02-01"}
                assert str(foreign.id) not in stored_fields
            elif user in (guest, admin):
                assert body["max_message_id"] == different_latest
            elif user.is_bot or user == other:
                assert body["max_message_id"] == -1
            if user.is_bot:
                assert "profile_data" not in body and "bot_type" in body and "bot_owner_id" in body
            profiles.append(
                {
                    "mode": mode,
                    "user": user.id,
                    "realm": user.realm_id,
                    "avatar": avatar,
                    "avatar_kind": avatar_kind,
                    "avatar_version": user.avatar_version,
                    "payload": body,
                    "native_body": native_body,
                }
            )

    assert len(profiles) == 11
    with path.open("x") as output:
        json.dump(profiles, output)
    print("Django self-profile references: 6 Basic and 5 session responses.")
    if native_wire:
        assert settings.LOCAL_UPLOADS_DIR is not None
        assert settings.TEST_SUITE and not settings.PRODUCTION
        with (path.parent / "profile-private-transport.json").open("x") as output:
            json.dump(
                {
                    "external_host": settings.EXTERNAL_HOST,
                    "session_cookie": settings.SESSION_COOKIE_NAME,
                    "csrf_cookie": settings.CSRF_COOKIE_NAME,
                    "auth_backends": settings.AUTHENTICATION_BACKENDS,
                    "static_url": settings.STATIC_URL,
                    "welcome": settings.WELCOME_BOT,
                    "notification": settings.NOTIFICATION_BOT,
                    "gateway": settings.EMAIL_GATEWAY_BOT,
                    "gravatar": settings.ENABLE_GRAVATAR,
                    "gravatar_overrides": settings.GRAVATAR_REALM_OVERRIDE,
                    "default_avatar_uri": settings.DEFAULT_AVATAR_URI,
                    "cases": transport_cases,
                },
                output,
            )
        (path.parent / "profile-synthetic-session-signing").write_text(settings.SECRET_KEY)
        (path.parent / "profile-synthetic-avatar-salt").write_text(settings.AVATAR_SALT)
        print(
            "Django default native bridge and pure Python fallback have equal decoded bodies but different bytes."
        )


def emit_presentation_reference(root: Path) -> None:
    from scripts.lib.zulip_tools import get_tzdata_zi
    from zerver.lib.avatar import get_avatar_field
    from zerver.lib.timezone import get_canonical_timezone_map
    from zerver.models.users import is_cross_realm_bot_email

    # Use the same installed read-only timezone source as Django.
    with get_tzdata_zi() as tzdata:
        (root / "profile-tzdata.zi").write_text(tzdata.read())
    with (root / "profile-timezone-aliases.json").open("x") as alias_output:
        json.dump(get_canonical_timezone_map(), alias_output)

    # Test Django's avatar branches directly without any login, storage or fetch.
    system = min(settings.CROSS_REALM_BOT_EMAILS).upper()
    ordinary = "normal@example.test"
    references = []
    with (
        patch("zerver.lib.avatar.get_static_avatar_url", return_value="system_bot"),
        patch("zerver.lib.avatar.user_avatar_base_path_from_ids", return_value="fixture-avatar"),
        patch("zerver.lib.avatar.get_avatar_url", return_value="stored"),
        patch("zerver.lib.avatar.get_gravatar_url", return_value="default"),
    ):
        for public in (system, ordinary):
            for delivery in (system, ordinary):
                for source in ("G", "J", "U"):
                    value = get_avatar_field(
                        1, 1, delivery, source, 1, medium=False, client_gravatar=False
                    )
                    references.append(
                        {
                            "email": public,
                            "delivery_email": delivery,
                            "source": source,
                            "kind": value,
                            "is_system_bot": is_cross_realm_bot_email(public),
                        }
                    )
    with (root / "profile-avatar-cases.json").open("x") as output:
        json.dump(
            {"system_bot_emails": sorted(settings.CROSS_REALM_BOT_EMAILS), "cases": references},
            output,
        )
    print("Django presentation references: complete tzdata aliases and 12 avatar/system-bot cases.")


def emit_avatar_handoff_reference(root: Path) -> None:
    """Produce resolved URLs without an HTTP request or a storage backend."""
    from django.test import override_settings

    from zerver.lib.avatar import get_avatar_field
    from zerver.lib.timezone import canonicalize_timezone
    from zerver.lib.upload.s3 import S3UploadBackend
    from zerver.management.commands.export_rust_alert_word_cache import (
        lowercase_tables,
        publish_json,
    )
    from zerver.models import Realm, UserProfile

    realm = Realm.objects.get(string_id="zulip")
    other_realm = Realm.objects.get(string_id="zephyr")
    bot_email = "handoff-bot@example.invalid"
    fixtures = (
        ("stored_user", realm.id, UserProfile.AVATAR_FROM_USER, False),
        ("stored_jdenticon", other_realm.id, UserProfile.AVATAR_FROM_JDENTICON, False),
        ("realm_default", other_realm.id, UserProfile.AVATAR_FROM_GRAVATAR, False),
        ("system_bot", realm.id, UserProfile.AVATAR_FROM_USER, True),
    )

    users = []
    for label, realm_id, source, is_bot in fixtures:
        address = bot_email if is_bot else f"{label}@example.invalid"
        user = UserProfile(
            realm_id=realm_id,
            full_name=f"Avatar handoff fixture {label}",
            email=address,
            delivery_email=address,
            is_bot=is_bot,
            bot_type=UserProfile.DEFAULT_BOT if is_bot else None,
            avatar_source=source,
            avatar_version=17,
            timezone="US/Eastern",
        )
        user.set_unusable_password()
        users.append(user)
    UserProfile.objects.bulk_create(users)

    publish_json(root / "profile-lowercase.json", lowercase_tables())
    cases = []
    for generation in (1, 2):
        upload_base = f"https://upload-{generation}.example.invalid/"
        upload_backend = object.__new__(S3UploadBackend)
        upload_backend.public_upload_url_base = upload_base
        static_base = f"https://static-{generation}.example.invalid"
        default_uri = "https://default.example.invalid/avatar.png"
        gravatar_overrides = {other_realm.id: True} if generation == 2 else {}
        with (
            override_settings(
                CROSS_REALM_BOT_EMAILS={bot_email},
                WELCOME_BOT=bot_email,
                AVATAR_SALT="synthetic-avatar-resolver-2026",
                DEBUG=False,
                STATIC_ROOT="",
                ENABLE_GRAVATAR=False,
                DEFAULT_AVATAR_URI=default_uri,
                GRAVATAR_REALM_OVERRIDE=gravatar_overrides,
            ),
            patch("zerver.lib.avatar.staticfiles_storage") as static,
            patch("zerver.lib.upload.get_upload_backend", return_value=upload_backend),
        ):
            static.url.side_effect = lambda path, base=static_base: f"{base}/{path}"
            for (label, _, _, is_bot), user in zip(fixtures, users, strict=True):
                avatar = get_avatar_field(
                    user.id,
                    user.realm_id,
                    user.delivery_email,
                    user.avatar_source,
                    user.avatar_version,
                    medium=False,
                    client_gravatar=False,
                )
                assert avatar is not None, (label, generation)
                if label.startswith("stored_"):
                    kind = "stored"
                    assert avatar.startswith(upload_base)
                elif is_bot:
                    kind = "system_bot"
                    static.url.assert_called_once_with("images/static_avatars/welcome-bot.png")
                else:
                    kind = "default"

                timezone_name = canonicalize_timezone(user.timezone)
                assert timezone_name == "America/New_York"
                cases.append(
                    {
                        "label": label,
                        "generation": generation,
                        "user": user.id,
                        "realm": user.realm_id,
                        "avatar_version": user.avatar_version,
                        "avatar_source": user.avatar_source,
                        "avatar_kind": kind,
                        "expected_url": avatar,
                        "timezone": timezone_name,
                        "is_bot": is_bot,
                    }
                )

    with (root / "profile-avatar-handoff.json").open("x") as output:
        json.dump({"system_bot_emails": [bot_email], "cases": cases}, output)
    print("Django avatar handoff references: 8 real URLs across 2 settings generations.")


def emit_default_avatar_reference(root: Path) -> None:
    from django.test import override_settings

    from zerver.lib.avatar import get_gravatar_url

    cases = []
    for enabled in (False, True):
        for override in (None, False, True):
            for configured in (
                None,
                "https://example.invalid/a%2Fb.png?theme=x%20y#part",
                "/configured.svg?#",
            ):
                realm = 1337
                overrides = {} if override is None else {realm: override}
                email = "İ.AΣ'@ExAmPlE.invalid"
                version = 21
                static_url = "/static/images/default-avatar.123abc.png?source=manifest"
                with (
                    override_settings(
                        ENABLE_GRAVATAR=enabled,
                        GRAVATAR_REALM_OVERRIDE=overrides,
                        DEFAULT_AVATAR_URI=configured,
                    ),
                    patch("zerver.lib.avatar.staticfiles_storage") as storage,
                ):
                    storage.url.return_value = static_url
                    url = get_gravatar_url(email, version, realm)
                    if not overrides.get(realm, enabled) and configured is None:
                        storage.url.assert_called_once_with("images/default-avatar.png")
                    else:
                        storage.url.assert_not_called()
                cases.append(
                    {
                        "enabled": enabled,
                        "overrides": overrides,
                        "configured": configured,
                        "email": email,
                        "realm": realm,
                        "version": version,
                        "static_url": static_url,
                        "url": url,
                    }
                )
    with (root / "profile-default-avatar.json").open("x") as output:
        json.dump(cases, output)
    print("Django small default avatar references: 18 public URL cases.")


def emit_upload_and_bot_avatar_reference(root: Path) -> None:
    from django.test import override_settings

    from zerver.lib.avatar import get_avatar_field, get_static_avatar_url
    from zerver.lib.upload.local import LocalUploadBackend
    from zerver.lib.upload.s3 import S3UploadBackend
    from zerver.models import UserProfile

    # These methods only format URLs, so no client or storage connection is needed.
    local = object.__new__(LocalUploadBackend)
    s3 = object.__new__(S3UploadBackend)
    s3.public_upload_url_base = "https://assets.example.invalid/bucket/prefix/"
    salt = "synthetic-own-profile-avatar-only"
    stored = []
    for backend_name, backend in (("local", local), ("s3", s3)):
        for version in (17, 18):
            for source in (UserProfile.AVATAR_FROM_USER, UserProfile.AVATAR_FROM_JDENTICON):
                with (
                    override_settings(AVATAR_SALT=salt, CROSS_REALM_BOT_EMAILS=set()),
                    patch("zerver.lib.upload.get_upload_backend", return_value=backend),
                ):
                    url = get_avatar_field(
                        524,
                        713,
                        "stored@example.invalid",
                        source,
                        version,
                        medium=False,
                        client_gravatar=False,
                    )
                stored.append(
                    {
                        "backend": backend_name,
                        "version": version,
                        "url": url,
                    }
                )

    bots = []
    names = {
        "welcome@example.invalid": "welcome-bot",
        "notify@example.invalid": "notification-bot",
        "gateway@example.invalid": "emailgateway",
        "unknown@example.invalid": "unknown",
        "WELCOME@example.invalid": "unknown",
    }
    for email, file_name in names.items():
        path = f"images/static_avatars/{file_name}.png"
        manifest_url = f"https://assets.example.invalid/static/{file_name}.abc123.png"
        for mode, present in (
            ("dev", True),
            ("dev", False),
            ("production", True),
            ("production", False),
            ("unchecked", True),
        ):
            with (
                override_settings(
                    DEBUG=mode == "dev",
                    STATIC_ROOT="" if mode == "unchecked" else "/synthetic-static",
                    WELCOME_BOT="welcome@example.invalid",
                    NOTIFICATION_BOT="notify@example.invalid",
                    EMAIL_GATEWAY_BOT="gateway@example.invalid",
                ),
                patch("zerver.lib.avatar.staticfiles_storage") as storage,
                patch("django.contrib.staticfiles.finders.find") as finder,
            ):
                storage.url.return_value = manifest_url
                storage.exists.return_value = present
                finder.return_value = "/synthetic-static/asset" if present else None
                if mode == "dev" and not present:
                    try:
                        get_static_avatar_url(email, medium=False)
                    except AssertionError:
                        url = None
                    else:
                        raise AssertionError("Missing development file should fail")
                else:
                    url = get_static_avatar_url(email, medium=False)
                if mode == "dev":
                    finder.assert_called_once_with(path)
                if mode == "production":
                    storage.exists.assert_called_once_with(path)
                if present:
                    storage.url.assert_called_once_with(path)
                else:
                    storage.url.assert_not_called()
            bots.append(
                {
                    "email": email,
                    "path": path,
                    "manifest_url": manifest_url,
                    "mode": mode,
                    "present": present,
                    "url": url,
                }
            )
    with (root / "profile-upload-bot-avatar.json").open("x") as output:
        json.dump({"stored": stored, "bots": bots}, output)
    print("Django small-avatar references: 8 local/S3 and 25 system-bot cases.")


def emit_profile_manifest_reference(root: Path) -> None:
    from django.test import override_settings

    from zerver.lib.avatar import get_gravatar_url, get_static_avatar_url
    from zerver.lib.storage import ZulipStorage

    static_root = root / "avatar-static"
    files = ("images/default-avatar.png", "images/static_avatars/welcome-bot.png")
    for path in files:
        target = static_root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(b"synthetic test asset")
    paths = {
        files[0]: files[0],
        files[1]: "images/static_avatars/welcome-bot.aabbccddeeff.png",
    }
    manifest = root / "staticfiles.json"
    manifest.write_text(json.dumps({"version": "1.1", "paths": paths, "hash": "fixture"}))
    with override_settings(
        DEBUG=False,
        STATIC_ROOT=str(static_root),
        STATIC_URL="https://assets.example.invalid/static/",
        DEPLOY_ROOT=str(root),
        ENABLE_GRAVATAR=False,
        DEFAULT_AVATAR_URI=None,
        GRAVATAR_REALM_OVERRIDE={},
        WELCOME_BOT="welcome@example.invalid",
        NOTIFICATION_BOT="notification@example.invalid",
    ):
        storage = ZulipStorage()
        with patch("zerver.lib.avatar.staticfiles_storage", storage):
            data = {
                "default": get_gravatar_url("someone@example.invalid", 17, 1),
                "known": get_static_avatar_url("welcome@example.invalid", False),
                "missing": get_static_avatar_url("notification@example.invalid", False),
            }
    (root / "profile-manifest-reference.json").write_text(json.dumps(data))
    print("Django manifest lookup: hashed bot, missing bot and versioned default URLs.")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", type=Path, required=True)
    parser.add_argument("--native-wire", action="store_true")
    args = parser.parse_args()
    root = args.fixture_root.resolve(strict=True)
    validate_local_root(root)
    if any(name.startswith("ZULIP_RUST_") for name in os.environ):
        raise RuntimeError("the reference must use Django with native bridges disabled")
    validate_fixture(root)
    django.setup()
    verify_private_database()
    with patch.dict(os.environ, {"ZULIP_RUST_OWN_PROFILE_PAYLOAD": "0"}):
        emit_reference(root / "own-profile.json", native_wire=args.native_wire)
    emit_presentation_reference(root)
    emit_avatar_handoff_reference(root)
    emit_default_avatar_reference(root)
    emit_upload_and_bot_avatar_reference(root)
    emit_profile_manifest_reference(root)


if __name__ == "__main__":
    main()

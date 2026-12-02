# ruff: noqa: INP001
"""Record Django icon results against disposable local upload files."""

import json
import os
import socket
from base64 import b64decode, b64encode
from pathlib import Path
from uuid import UUID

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
    from zerver.lib.channel_icon import channel_icon_path
    from zerver.models import Realm, Stream, Subscription, UserProfile

    realm = Realm.objects.get(string_id="zulip")
    users = UserProfile.objects.filter(realm=realm)
    owner = users.get(delivery_email="desdemona@zulip.com")
    member = users.get(delivery_email="hamlet@zulip.com")
    guest = users.get(delivery_email="polonius@zulip.com")
    foreign = Stream.objects.filter(realm__string_id="zephyr").first()
    assert foreign is not None
    private, public, absent = list(Stream.objects.filter(realm=realm).order_by("id")[:3])
    key = UUID("11223344-5566-4788-99aa-bbccddeeff00")
    Stream.objects.filter(id=private.id).update(
        invite_only=True,
        is_web_public=False,
        deactivated=True,
        icon_key=key,
    )
    Stream.objects.filter(id=public.id).update(
        invite_only=False,
        is_web_public=True,
        history_public_to_subscribers=True,
        icon_key=key,
    )
    Stream.objects.filter(id=absent.id).update(
        invite_only=False,
        is_web_public=True,
        history_public_to_subscribers=True,
        icon_key=None,
    )
    Subscription.objects.filter(user_profile=guest, recipient_id=private.recipient_id).update(
        active=False
    )
    assert settings.LOCAL_UPLOADS_DIR is not None
    base = Path(settings.LOCAL_UPLOADS_DIR).resolve(strict=True)
    assert base.is_relative_to(root)
    blob = b64decode(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aK9sAAAAASUVORK5CYII="
    )
    for channel in (private, public):
        file = base / "files" / channel_icon_path(realm.id, channel.id, key)
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_bytes(blob)
    cases = []
    for label, actor, channel, version, status in (
        ("archived-admin", owner, private, None, 200),
        ("public-guest", guest, public, str(key), 200),
        ("denied-private", guest, private, None, 400),
        ("stale", member, public, "wrong", 404),
        ("uppercase-version", member, public, str(key).upper(), 404),
        ("absent-version", owner, public, "", 404),
        ("no-icon", member, absent, None, 404),
        ("foreign-channel", owner, foreign, None, 400),
    ):
        query = {"v": version} if version is not None else {}
        token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
        client = Client()
        path = f"/api/v1/streams/{channel.id}/icon"
        headers = {"Host": actor.realm.host, "Authorization": f"Basic {token}"}
        response = client.get(path, query, headers=headers)
        head = client.head(path, query, headers=headers)
        assert response.status_code == head.status_code == status and not head.content, (
            label,
            response.status_code,
            head.status_code,
        )
        expected_path = None
        if status == 200:
            assert response.content == blob and response["Content-Type"] == "image/png"
            expected_path = channel_icon_path(realm.id, channel.id, key)
        elif status == 400:
            assert response.json()["msg"] == "Invalid channel ID"
        cases.append(
            {
                "label": label,
                "actor": actor.id,
                "realm": realm.id,
                "channel": channel.id,
                "version": version,
                "status": status,
                "key": str(key),
                "path": expected_path,
            }
        )
    (root / "channel-icon-selection.json").write_text(json.dumps(cases))
    (root / "channel-icon-reference.png").write_bytes(blob)
    (root / "channel-icon-upload-root").write_text(str(base))

    Realm.objects.filter(id=realm.id).update(enable_spectator_access=True)
    cases = []
    for label, channel, version, enabled, wanted in (
        ("public", public, None, True, 200),
        ("private", private, None, True, 400),
        ("stale", public, "wrong", True, 404),
        ("no-icon", absent, None, True, 404),
        ("feature-disabled", public, None, False, 401),
        ("foreign", foreign, None, True, 400),
    ):
        query = {"v": version} if version is not None else {}
        client = Client()
        with override_settings(WEB_PUBLIC_STREAMS_ENABLED=enabled):
            response = client.get(
                f"/json/streams/{channel.id}/icon", query, headers={"Host": realm.host}
            )
            basic = client.get(
                f"/api/v1/streams/{channel.id}/icon", query, headers={"Host": realm.host}
            )
        assert basic.status_code == 401, (label, basic.status_code)
        assert response.status_code == wanted, (label, response.status_code)
        path = None
        if wanted == 200:
            assert response.content == blob
            path = channel_icon_path(realm.id, channel.id, key)
        cases.append(
            {
                "label": label,
                "actor": 0,
                "realm": realm.id,
                "channel": channel.id,
                "version": version,
                "status": wanted,
                "key": str(key),
                "path": path,
                "enabled": enabled,
            }
        )
    (root / "channel-icon-spectator.json").write_text(json.dumps(cases))

    wire = []
    for label, actor, scope, channel, version, enabled in (
        ("basic-archived", owner, realm, private, None, True),
        ("basic-public", guest, realm, public, str(key), True),
        ("basic-stale", member, realm, public, "wrong", True),
        ("basic-denied", guest, realm, private, None, True),
        ("session-public", member, realm, public, None, True),
        ("session-no-icon", owner, realm, absent, None, True),
        ("spectator-public", None, realm, public, None, True),
        ("spectator-stale", None, realm, public, "wrong", True),
        ("spectator-denied", None, realm, private, None, True),
        ("spectator-feature-off", None, realm, public, None, False),
    ):
        query = {"v": version} if version is not None else {}
        client = Client()
        credentials = {}
        if label.startswith("basic"):
            assert actor is not None
            token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
            credentials = {"Authorization": f"Basic {token}"}
        elif actor is not None:
            client.force_login(actor)
            credentials = {
                "Cookie": f"{settings.SESSION_COOKIE_NAME}={client.cookies[settings.SESSION_COOKIE_NAME].value}"
            }
        prefix = "/api/v1" if label.startswith("basic") else "/json"
        path = f"{prefix}/streams/{channel.id}/icon"
        headers = {"Host": scope.host, **(credentials if label.startswith("basic") else {})}
        with override_settings(WEB_PUBLIC_STREAMS_ENABLED=enabled):
            response = client.get(path, query, headers=headers)
            head = client.head(path, query, headers=headers)
        assert response.status_code == head.status_code and not head.content
        target = path + (f"?v={version}" if version is not None else "")
        wire.append(
            {
                "label": label,
                "viewer": actor.id if actor else None,
                "path": target,
                "headers": credentials,
                "host": scope.host,
                "enabled": enabled,
                "status": response.status_code,
                "body": b64encode(response.content).decode(),
                "content_type": response["Content-Type"],
                "cache_control": response.get("Cache-Control"),
                "vary": response.get("Vary"),
            }
        )
    print(
        [(w["label"], w["status"], w["content_type"], w["cache_control"], w["vary"]) for w in wire]
    )
    (root / "channel-icon-http.json").write_text(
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
    (root / "channel-icon-fixture-signing").write_text(settings.SECRET_KEY)


if __name__ == "__main__":
    main()

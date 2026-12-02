# ruff: noqa: INP001
"""Record the legacy realm-presence API on a disposable Django test database."""

import json
import os
import socket
import sys
import unicodedata
from base64 import b64encode
from datetime import UTC, datetime, timedelta
from pathlib import Path

import django
import time_machine
from django.conf import settings
from django.test import Client, override_settings
from read_proxy_fixture import validate_fixture, validate_local_root


def main() -> None:
    root = Path(os.environ["ZULGOLD_FIXTURE_ROOT"]).resolve(strict=True)
    validate_local_root(root)
    assert socket.if_nameindex() == [(1, "lo")]
    django.setup()
    validate_fixture(root)
    from zerver.models import (
        NamedUserGroup,
        Realm,
        Recipient,
        Subscription,
        UserPresence,
        UserProfile,
    )

    realm = Realm.objects.get(string_id="zulip")
    users = UserProfile.objects.filter(realm=realm)
    owner = users.get(delivery_email="desdemona@zulip.com")
    guest = users.get(delivery_email="polonius@zulip.com")
    member = users.get(delivery_email="hamlet@zulip.com")
    boundary = users.get(delivery_email="iago@zulip.com")
    excluded = users.get(delivery_email="cordelia@zulip.com")
    inactive = users.get(delivery_email="othello@zulip.com")
    bot = users.get(delivery_email="default-bot@zulip.com")
    foreign = UserProfile.objects.filter(
        realm__string_id="zephyr", is_active=True, is_bot=False
    ).first()
    assert foreign is not None
    stage_live = os.environ.get("ZULIP_REALM_PRESENCE_STAGING") == "1"
    clock = datetime.now(UTC) if stage_live else datetime(2026, 12, 2, 8, 0, 0, 250000, tzinfo=UTC)
    cutoff = clock - timedelta(days=14)
    public = "realm-presence-fixture@testserver"
    UserProfile.objects.filter(id=member.id).update(
        email=public, date_joined=clock - timedelta(days=1)
    )
    UserProfile.objects.filter(id=inactive.id).update(is_active=False)
    UserPresence.objects.filter(realm_id__in=[realm.id, foreign.realm_id]).delete()
    for user, active, connected in [
        (owner, clock, clock),
        (guest, clock, clock),
        (member, None, clock),
        (boundary, cutoff, cutoff),
        (excluded, cutoff, cutoff - timedelta(microseconds=1)),
        (inactive, clock, clock),
        (bot, clock, clock),
        (foreign, clock, clock),
    ]:
        UserPresence.objects.create(
            user_profile=user,
            realm_id=user.realm_id,
            last_active_time=active,
            last_connected_time=connected,
        )
    group = NamedUserGroup.objects.get(realm=realm, name="role:members", is_system_group=True)
    Realm.objects.filter(id=realm.id).update(can_access_all_users_group_id=group.id)
    owner_sub = Subscription.objects.filter(
        user_profile=owner, active=True, is_user_active=True, recipient__type=Recipient.STREAM
    ).first()
    assert owner_sub is not None
    Subscription.objects.filter(user_profile=guest).update(active=False)
    Subscription.objects.filter(recipient_id=owner_sub.recipient_id).exclude(
        user_profile=owner
    ).update(active=False)
    Subscription.objects.update_or_create(
        user_profile=guest,
        recipient_id=owner_sub.recipient_id,
        defaults={"active": True, "is_user_active": True},
    )

    specs = [
        ("member-view", owner, True, {owner.email, guest.email, public, boundary.email}),
        ("guest-restricted", guest, True, {owner.email, guest.email}),
        ("guest-setting-off", guest, False, {owner.email, guest.email, public, boundary.email}),
        ("bot-view", bot, True, {owner.email, guest.email, public, boundary.email}),
        ("other-realm", foreign, True, {foreign.email}),
    ]
    cases = []
    with time_machine.travel(clock, tick=False):
        for label, actor, limits, emails in specs:
            token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
            client = Client()
            with override_settings(CAN_ACCESS_ALL_USERS_GROUP_LIMITS_PRESENCE=limits):
                auth = {"Authorization": f"Basic {token}"}
                reply = client.get(
                    "/api/v1/realm/presence", headers={"Host": actor.realm.host, **auth}
                )
                assert (
                    client.head(
                        "/api/v1/realm/presence", headers={"Host": actor.realm.host, **auth}
                    ).status_code
                    == 200
                )
                transports = [{"path": "/api/v1/realm/presence", "headers": auth}]
                if not actor.is_bot:
                    web = Client()
                    web.force_login(actor)
                    cookie = {
                        "Cookie": f"{settings.SESSION_COOKIE_NAME}={web.cookies[settings.SESSION_COOKIE_NAME].value}"
                    }
                    web_get = web.get("/json/realm/presence", headers={"Host": actor.realm.host})
                    assert web_get.status_code == 200 and web_get.json() == reply.json()
                    assert (
                        web.head(
                            "/json/realm/presence", headers={"Host": actor.realm.host}
                        ).status_code
                        == 200
                    )
                    transports.append({"path": "/json/realm/presence", "headers": cookie})
            assert reply.status_code == 200, (label, reply.status_code)
            result = reply.json()
            assert result.pop("result") == "success" and result.pop("msg") == ""
            assert set(result) == {"presences", "server_timestamp"}
            assert set(result["presences"]) == emails, label
            for value in result["presences"].values():
                assert value["aggregated"]["status"] in {"active", "idle"}
                assert value["website"]["pushable"] is False
            cases.append(
                {
                    "label": label,
                    "viewer": actor.id,
                    "realm": actor.realm_id,
                    "limits": limits,
                    "expected": result,
                    "host": actor.realm.host,
                    "transports": transports,
                }
            )
    (root / "realm-presence-reference.json").write_text(
        json.dumps(
            {
                "sampled_at_us": int(clock.timestamp() * 1_000_000),
                "server_timestamp": clock.timestamp(),
                "offset_seconds": settings.PRESENCE_LEGACY_EVENT_OFFSET_FOR_ACTIVITY_SECONDS,
                "cases": cases,
                "boundary_email": boundary.email,
                "external_host": settings.EXTERNAL_HOST,
                "session_cookie": settings.SESSION_COOKIE_NAME,
                "csrf_cookie": settings.CSRF_COOKIE_NAME,
                "auth_backends": settings.AUTHENTICATION_BACKENDS,
            }
        )
    )
    (root / "realm-presence-fixture-signing").write_text(settings.SECRET_KEY)
    if stage_live:
        decimal = {
            chr(cp): digit
            for cp in range(128, sys.maxunicode + 1)
            if (digit := unicodedata.decimal(chr(cp), None)) is not None
        }
        (root / "realm-presence-stage-config.json").write_text(
            json.dumps(
                {
                    "format": 1,
                    "decimal_digits": decimal,
                    "max_integer_digits": sys.get_int_max_str_digits(),
                    "group_limits": settings.CAN_ACCESS_ALL_USERS_GROUP_LIMITS_PRESENCE,
                    "offset_seconds": settings.PRESENCE_LEGACY_EVENT_OFFSET_FOR_ACTIVITY_SECONDS,
                    "offline_threshold_seconds": settings.OFFLINE_THRESHOLD_SECS,
                }
            )
        )
    print(f"Django recorded {len(cases)} legacy realm-presence responses.", flush=True)


if __name__ == "__main__":
    main()

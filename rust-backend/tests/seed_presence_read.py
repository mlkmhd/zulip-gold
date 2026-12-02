# ruff: noqa: INP001
"""Record Django's own single-user presence responses in a synthetic database."""

import json
import os
import socket
import sys
import unicodedata
from base64 import b64encode
from datetime import UTC, datetime, timedelta
from pathlib import Path
from urllib.parse import quote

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
    from zerver.models import NamedUserGroup, Realm, Subscription, UserPresence, UserProfile

    realm = Realm.objects.get(string_id="zulip")
    members = UserProfile.objects.filter(realm=realm)
    owner = members.get(delivery_email="desdemona@zulip.com")
    member = members.get(delivery_email="hamlet@zulip.com")
    guest = members.get(delivery_email="polonius@zulip.com")
    bot = members.get(delivery_email="default-bot@zulip.com")
    no_row = members.get(delivery_email="cordelia@zulip.com")
    inactive = members.get(delivery_email="othello@zulip.com")
    foreign = UserProfile.objects.filter(
        realm__string_id="zephyr", is_active=True, is_bot=False
    ).first()
    assert foreign is not None
    clock = datetime(2026, 12, 2, 8, 0, 0, 250000, tzinfo=UTC)
    joined = clock - timedelta(days=2)
    visible_email = "presence-fixture@testserver"
    UserProfile.objects.filter(id=member.id).update(email=visible_email, date_joined=joined)
    UserProfile.objects.filter(id=owner.id).update(date_joined=joined)
    UserProfile.objects.filter(id=inactive.id).update(is_active=False)
    UserPresence.objects.filter(user_profile_id__in=[owner.id, member.id, no_row.id]).delete()
    UserPresence.objects.create(
        user_profile=owner, realm=realm, last_active_time=clock, last_connected_time=clock
    )
    UserPresence.objects.create(
        user_profile=member, realm=realm, last_active_time=None, last_connected_time=clock
    )
    Subscription.objects.filter(user_profile=guest).update(active=False)
    role = NamedUserGroup.objects.get(realm=realm, name="role:members", is_system_group=True)
    Realm.objects.filter(id=realm.id).update(can_access_all_users_group_id=role.id)
    specs = [
        ("active", owner, owner.id, True, "present"),
        ("null-active-public-email", owner, visible_email.upper(), True, "present"),
        ("not-delivery-email", owner, member.delivery_email, True, "unknown"),
        ("missing", owner, 2147483647, True, "unknown"),
        ("deactivated", owner, inactive.id, True, "unknown"),
        ("other-realm", owner, foreign.id, True, "unknown"),
        ("bot", guest, bot.id, True, "bot"),
        ("no-row", owner, no_row.id, True, "no_presence"),
        ("guest-restricted", guest, member.id, True, "restricted"),
        ("guest-setting-off", guest, member.id, False, "present"),
    ]
    cases = []
    with time_machine.travel(clock, tick=False):
        for label, actor, selector, group_limits, outcome in specs:
            client = Client()
            client.force_login(actor)
            path = f"/json/users/{quote(str(selector), safe='@')}/presence"
            api_path = path.replace("/json/", "/api/v1/", 1)
            token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
            auth = {"Authorization": f"Basic {token}"}
            cookie = {
                "Cookie": f"{settings.SESSION_COOKIE_NAME}={client.cookies[settings.SESSION_COOKIE_NAME].value}"
            }
            with override_settings(CAN_ACCESS_ALL_USERS_GROUP_LIMITS_PRESENCE=group_limits):
                response = client.get(path, headers={"Host": actor.realm.host})
                web_head = client.head(path, headers={"Host": actor.realm.host})
                api = Client()
                api_response = api.get(api_path, headers={"Host": actor.realm.host, **auth})
                api_head = api.head(api_path, headers={"Host": actor.realm.host, **auth})
            assert api_response.status_code == response.status_code
            assert api_response.json() == response.json()
            assert web_head.status_code == api_head.status_code == response.status_code
            assert response.status_code == (200 if outcome == "present" else 400), (
                label,
                response.status_code,
            )
            result = response.json()
            if outcome != "present":
                error = {
                    "unknown": "No such user",
                    "bot": "Presence is not supported for bot users.",
                    "restricted": "Insufficient permission",
                    "no_presence": f"No presence data for {selector}",
                }[outcome]
                assert result["msg"] == error, (label, result["msg"])
            cases.append(
                {
                    "label": label,
                    "viewer": actor.id,
                    "realm": actor.realm_id,
                    "id": selector if isinstance(selector, int) else None,
                    "email": selector if isinstance(selector, str) else None,
                    "group_limits": group_limits,
                    "outcome": outcome,
                    "expected": result,
                    "transports": [
                        {"path": path, "headers": cookie, "status": response.status_code},
                        {"path": api_path, "headers": auth, "status": api_response.status_code},
                    ],
                    "host": actor.realm.host,
                }
            )
    decimals = {
        chr(codepoint): digit
        for codepoint in range(128, sys.maxunicode + 1)
        if (digit := unicodedata.decimal(chr(codepoint), None)) is not None
    }
    limit = sys.get_int_max_str_digits()
    selectors = [
        "",
        "123",
        "00123",
        "+12",
        "-12",
        "+0",
        "-0",
        "1_2",
        "1__2",
        "_12",
        "12_",
        "1_ 2",
        "1.0",
        "1e2",
        "١٢",
        " ١_２ ",
        "＋1",
        "Ⅳ",
        "²",
        "①",
        "  \t\n+42   ",
        "\u00a0+42\u2009",
        "\u001c42\u001f",
        "\u001cpresence@testserver\u001f",
        "  Public@example.test  ",
        "-2147483648",
        "-2147483649",
        "2147483647",
        "2147483648",
        "99999999999999999999999999",
        "0" * (limit + 1),
    ]
    selectors.extend(decimals)
    selector_cases = []
    for selector in selectors:
        try:
            value = int(selector)
        except ValueError:
            expected = {"email": selector.strip()}
        else:
            expected = {"id": value} if -(2**31) <= value < 2**31 else {"out_of_range": True}
        selector_cases.append({"selector": selector, "expected": expected})
    (root / "presence-reference.json").write_text(
        json.dumps(
            {
                "cases": cases,
                "now": int(clock.timestamp()),
                "server_timestamp": clock.timestamp(),
                "threshold": settings.OFFLINE_THRESHOLD_SECS,
                "selector_cases": selector_cases,
                "decimal_digits": decimals,
                "max_integer_digits": limit,
                "external_host": settings.EXTERNAL_HOST,
                "session_cookie": settings.SESSION_COOKIE_NAME,
                "csrf_cookie": settings.CSRF_COOKIE_NAME,
                "auth_backends": settings.AUTHENTICATION_BACKENDS,
            }
        )
    )
    (root / "presence-fixture-signing").write_text(settings.SECRET_KEY)
    print(f"Django recorded {len(cases)} actual synthetic presence responses.", flush=True)


if __name__ == "__main__":
    main()

"""Django invitation-list reference using only disposable fake records."""

import base64
import json
from datetime import timedelta
from pathlib import Path

from django.conf import settings
from django.contrib.contenttypes.models import ContentType
from django.db import connection
from django.test import Client
from django.utils.timezone import now

from confirmation.models import Confirmation
from confirmation.settings import STATUS_REVOKED, STATUS_USED
from zerver.models import Realm, UserProfile
from zerver.models.prereg_users import MultiuseInvite, PreregistrationUser


def capture(path: Path) -> None:
    assert settings.TEST_SUITE and not settings.PRODUCTION
    with connection.cursor() as cursor:
        cursor.execute(
            "SELECT inet_server_addr(), current_database(), current_setting('listen_addresses')"
        )
        address, database, listen = cursor.fetchone()
        assert address is None and database in {"restored_current", "zulip_test"} and listen == ""

    primary = Realm.objects.get(string_id="zulip")
    neighbor = Realm.objects.get(string_id="zephyr")
    owner, admin, member, guest, bot = list(
        UserProfile.objects.filter(realm=primary, is_active=True, is_bot=False).order_by("id")[:5]
    )
    outsider = (
        UserProfile.objects.filter(realm=neighbor, is_active=True, is_bot=False)
        .order_by("id")
        .first()
    )
    assert outsider is not None
    for actor, role in (
        (owner, UserProfile.ROLE_REALM_OWNER),
        (admin, UserProfile.ROLE_REALM_ADMINISTRATOR),
        (member, UserProfile.ROLE_MEMBER),
        (guest, UserProfile.ROLE_GUEST),
        (bot, UserProfile.ROLE_MEMBER),
        (outsider, UserProfile.ROLE_REALM_OWNER),
    ):
        actor.role = role
        actor.save(update_fields=["role"])
    bot.bot_type = UserProfile.DEFAULT_BOT
    bot.save(update_fields=["bot_type"])

    clock = now()
    soon = clock + timedelta(days=1)
    past = clock - timedelta(days=1)
    for index, (referrer, expiry, status) in enumerate(
        [
            (owner, soon, 0),
            (member, None, 0),
            (owner, past, 0),
            (member, soon, STATUS_REVOKED),
            (member, soon, STATUS_USED),
            (outsider, soon, 0),
        ],
        start=1,
    ):
        email = PreregistrationUser.objects.create(
            realm=referrer.realm,
            referred_by=referrer,
            email=f"fixture-invitation-{index}@example.invalid",
            status=status,
            notify_referrer_on_join=index % 2 == 0,
        )
        Confirmation.objects.create(
            realm=referrer.realm,
            content_type=ContentType.objects.get_for_model(PreregistrationUser),
            object_id=email.id,
            date_sent=clock,
            expiry_date=expiry,
            confirmation_key=f"fixture-email-{index}",
            type=Confirmation.INVITATION,
        )
        link = MultiuseInvite.objects.create(
            realm=referrer.realm, referred_by=referrer, status=status
        )
        Confirmation.objects.create(
            realm=referrer.realm,
            content_type=ContentType.objects.get_for_model(MultiuseInvite),
            object_id=link.id,
            date_sent=clock,
            expiry_date=expiry,
            confirmation_key=f"fixture-link-{index}",
            type=Confirmation.MULTIUSE_INVITE,
        )

    cases = []
    for actor, expected in (
        (owner, 5),
        (admin, 5),
        (member, 3),
        (guest, None),
        (bot, None),
        (outsider, 2),
    ):
        credentials = base64.b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
        response = Client().get(
            "/api/v1/invites",
            HTTP_HOST=actor.realm.host,
            HTTP_AUTHORIZATION=f"Basic {credentials}",
            HTTP_USER_AGENT="ZulipTerminal/1.0",
        )
        payload = response.json()
        if expected is not None:
            assert response.status_code == 200 and len(payload["invites"]) == expected
        else:
            assert response.status_code == 400
        cases.append(
            {
                "viewer_id": actor.id,
                "realm_id": actor.realm_id,
                "realm_url": actor.realm.url,
                "status": response.status_code,
                "payload": payload,
            }
        )
    path.write_text(json.dumps(cases), encoding="utf-8")

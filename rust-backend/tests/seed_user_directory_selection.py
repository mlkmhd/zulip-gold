# ruff: noqa: INP001
"""Capture actual directory visibility from one disposable Django database."""

import json
import os
import socket
from base64 import b64encode
from pathlib import Path

import django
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
        query = {"user_ids": json.dumps(selector)} if selector is not None else {}
        token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
        with override_settings(PARTIAL_USERS=partial):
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
            }
        )
    (root / "directory-selection.json").write_text(json.dumps(cases))


if __name__ == "__main__":
    main()

# ruff: noqa: INP001
"""Record the current own-subscriptions GET on a disposable Django test database."""

import json
import os
import socket
from base64 import b64encode
from pathlib import Path

import django
from django.test import Client
from read_proxy_fixture import validate_fixture, validate_local_root


def main() -> None:
    root = Path(os.environ["ZULGOLD_FIXTURE_ROOT"]).resolve(strict=True)
    validate_local_root(root)
    assert socket.if_nameindex() == [(1, "lo")]
    django.setup()
    validate_fixture(root)
    from zerver.models import Realm, Stream, Subscription, UserProfile

    realm = Realm.objects.get(string_id="zulip")
    users = UserProfile.objects.filter(realm=realm)
    owner = users.get(delivery_email="desdemona@zulip.com")
    member = users.get(delivery_email="hamlet@zulip.com")
    guest = users.get(delivery_email="polonius@zulip.com")
    empty = users.get(delivery_email="cordelia@zulip.com")
    public, private, archived, former = list(
        Stream.objects.filter(realm=realm, deactivated=False, is_web_public=False).order_by("id")[
            :4
        ]
    )
    Stream.objects.filter(id=private.id).update(invite_only=True)
    Stream.objects.filter(id=archived.id).update(deactivated=True)
    Subscription.objects.filter(user_profile__in=[owner, member, guest, empty]).update(active=False)
    for actor, stream, muted, active in (
        (member, public, False, True),
        (member, private, True, True),
        (member, archived, False, True),
        (member, former, False, False),
        (guest, private, False, True),
        (owner, public, True, True),
    ):
        Subscription.objects.update_or_create(
            user_profile=actor,
            recipient_id=stream.recipient_id,
            defaults={
                "active": active,
                "is_user_active": True,
                "color": "#12ab34",
                "is_muted": muted,
                "pin_to_top": True,
                "audible_notifications": None,
                "desktop_notifications": True,
                "email_notifications": False,
                "push_notifications": None,
                "wildcard_mentions_notify": False,
            },
        )

    cases = []
    for label, actor, ids in (
        ("member-active", member, {public.id, private.id}),
        ("guest-private", guest, {private.id}),
        ("owner-active", owner, {public.id}),
        ("empty", empty, set()),
    ):
        token = b64encode(f"{actor.delivery_email}:{actor.api_key}".encode()).decode()
        result = Client().get(
            "/api/v1/users/me/subscriptions",
            headers={"Host": actor.realm.host, "Authorization": f"Basic {token}"},
        )
        assert result.status_code == 200
        body = result.json()
        assert body.pop("result") == "success" and body.pop("msg") == ""
        assert set(body) == {"subscriptions"}
        rows = body["subscriptions"]
        assert {row["stream_id"] for row in rows} == ids, label
        assert [row["name"] for row in rows] == sorted(row["name"] for row in rows)
        for row in rows:
            assert "subscribers" not in row and "partial_subscribers" not in row
            assert row["in_home_view"] == (not row["is_muted"])
            assert row["audible_notifications"] is None
            assert row["pin_to_top"] is True
        cases.append({"label": label, "viewer": actor.id, "realm": actor.realm_id, "body": body})
    (root / "own-subscriptions-reference.json").write_text(json.dumps(cases))
    print(f"Django recorded {len(cases)} actual no-roster subscription responses.", flush=True)


if __name__ == "__main__":
    main()

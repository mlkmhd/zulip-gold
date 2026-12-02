# ruff: noqa: INP001
"""Record the current own-subscriptions GET on a disposable Django test database."""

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
    from zerver.models import Realm, Stream, Subscription, UserProfile

    realm = Realm.objects.get(string_id="zulip")
    users = UserProfile.objects.filter(realm=realm)
    owner = users.get(delivery_email="desdemona@zulip.com")
    member = users.get(delivery_email="hamlet@zulip.com")
    guest = users.get(delivery_email="polonius@zulip.com")
    empty = users.get(delivery_email="cordelia@zulip.com")
    bot = users.get(delivery_email="default-bot@zulip.com")
    UserProfile.objects.filter(id__in=[member.id, bot.id]).update(long_term_idle=True)
    UserProfile.objects.filter(id=owner.id).update(long_term_idle=False)
    public, private, archived, former = list(
        Stream.objects.filter(realm=realm, deactivated=False, is_web_public=False).order_by("id")[
            :4
        ]
    )
    Stream.objects.filter(id=private.id).update(invite_only=True, subscriber_count=2)
    Stream.objects.filter(id=public.id).update(subscriber_count=3)
    Subscription.objects.filter(
        recipient_id__in=[public.recipient_id, private.recipient_id]
    ).update(active=False)
    Stream.objects.filter(id=archived.id).update(deactivated=True)
    Subscription.objects.filter(user_profile__in=[owner, member, guest, empty]).update(active=False)
    for actor, stream, muted, active in (
        (member, public, False, True),
        (member, private, True, True),
        (member, archived, False, True),
        (member, former, False, False),
        (guest, private, False, True),
        (owner, public, True, True),
        (bot, public, False, True),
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
        for mode in ("false", "true", "partial"):
            with override_settings(MIN_PARTIAL_SUBSCRIBERS_CHANNEL_SIZE=3):
                result = Client().get(
                    "/api/v1/users/me/subscriptions",
                    {"include_subscribers": mode},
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
                assert row["in_home_view"] == (not row["is_muted"])
                assert row["audible_notifications"] is None
                assert row["pin_to_top"] is True
                partial = mode == "partial" and row["stream_id"] == public.id
                if mode == "false":
                    assert "subscribers" not in row and "partial_subscribers" not in row
                else:
                    key = "partial_subscribers" if partial else "subscribers"
                    other = "subscribers" if partial else "partial_subscribers"
                    assert other not in row
                    expected = (
                        {member.id, guest.id}
                        if row["stream_id"] == private.id
                        else ({owner.id, bot.id} if partial else {owner.id, member.id, bot.id})
                    )
                    assert row[key] == sorted(expected), (mode, label)
            cases.append(
                {
                    "label": label,
                    "viewer": actor.id,
                    "realm": actor.realm_id,
                    "body": body,
                    "mode": mode,
                }
            )
    (root / "own-subscriptions-reference.json").write_text(json.dumps(cases))
    print(
        f"Django recorded {len(cases)} actual no-roster, full and partial subscription responses.",
        flush=True,
    )


if __name__ == "__main__":
    main()

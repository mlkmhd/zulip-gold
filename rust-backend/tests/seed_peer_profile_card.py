# ruff: noqa: INP001
"""Record Django cards for synthetic, authorized users only."""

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
    from zerver.lib.users import (
        _prepare_user_row_presentation,
        get_custom_profile_field_values,
        user_profile_to_user_row,
    )
    from zerver.models import CustomProfileField, CustomProfileFieldValue, Realm, UserProfile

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


if __name__ == "__main__":
    main()

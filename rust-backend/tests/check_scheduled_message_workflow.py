# ruff: noqa: INP001
"""Rehearse scheduled-message writes, read routing, and rollback privately."""

from __future__ import annotations

import argparse
import json
import os
import secrets
import socket
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager, nullcontext
from dataclasses import replace
from pathlib import Path
from time import time
from typing import TYPE_CHECKING
from urllib.parse import urlencode

import django
from check_draft_workflow import Actor, Events, actor, request
from django.conf import settings
from django.test import override_settings
from read_activity_fixture import (
    ActivityObserver,
    private_activity_broker,
    rust_activity_environment,
)
from read_proxy_fixture import (
    PrivateReadProxy,
    ReadResult,
    compare_read_headers,
    private_read_proxy,
    process,
    reserve_port,
    validate_fixture,
    validate_local_root,
    verify_private_database,
    wait_until,
)
from read_quota_fixture import QuotaCounter, private_redis, rust_quota_environment

from zerver.lib.partial import partial
from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from read_proxy_fixture import PrivateActivity

    from zerver.models import NamedUserGroup, UserProfile
    from zerver.models.scheduled_jobs import APIScheduledDirectMessageDict

ROOT = Path(__file__).resolve().parents[2]
API = "/api/v1/scheduled_messages"
WEB = "/json/scheduled_messages"
MAP = "scheduled-messages-reschedule-map.conf"
DIRECT_MAP = "scheduled-messages-direct-map.conf"
ROUTE = "scheduled-messages-routes.conf"
OK = {"result": "success", "msg": ""}
INITIAL = "First synthetic scheduled message."
EDITED = "Edited synthetic scheduled message."
RETAINED = "Rescheduled after returning to Django."


def announce(events: Events, event: dict[str, object]) -> None:
    assert events.next() == {
        "event": {"type": "scheduled_messages", **event},
        "users": [events.owner.id],
    }
    events.assert_empty()
    events.count += 1


def card(
    id: int, owner: Actor, peer: Actor, content: str, when: int
) -> APIScheduledDirectMessageDict:
    from zerver.models import ScheduledMessage

    row = ScheduledMessage.objects.get(id=id, sender_id=owner.id)
    assert row.realm_id == owner.user.realm_id
    assert row.delivery_type == ScheduledMessage.SEND_LATER and not row.delivered
    expected: APIScheduledDirectMessageDict = {
        "scheduled_message_id": id,
        "to": [peer.id],
        "type": "private",
        "content": content,
        "rendered_content": f"<p>{content}</p>",
        "scheduled_delivery_timestamp": when,
        "failed": False,
    }
    assert row.to_dict() == expected
    return expected


def snapshot(
    proxy: PrivateReadProxy,
    owner: Actor,
    wanted: list[APIScheduledDirectMessageDict],
    upstream: str,
) -> tuple[ReadResult, ...]:
    results: list[ReadResult] = []
    for path in (API, WEB):
        actual = request(proxy, owner, "GET", path, upstream)
        assert json.loads(actual[1]) == {**OK, "scheduled_messages": wanted}
        head = request(proxy, owner, "HEAD", path, upstream)
        assert head[1] == b""
        results.extend((actual, head))
    return tuple(results)


def same_card(
    actual: tuple[ReadResult, ...], prior: tuple[ReadResult, ...], *, same_id: bool
) -> None:
    for index, (now, before) in enumerate(zip(actual, prior, strict=True)):
        assert now[0] == before[0]
        if index % 2 == 0:
            after_body, before_body = json.loads(now[1]), json.loads(before[1])
            if not same_id:
                for data in (after_body, before_body):
                    [item] = data["scheduled_messages"]
                    item["scheduled_message_id"] = 0
            assert after_body == before_body
        else:
            assert now[1] == before[1]
        if same_id:
            compare_read_headers(now, before, "scheduled-message snapshot")


def create(
    proxy: PrivateReadProxy, owner: Actor, peer: Actor, events: Events, when: int, upstream: str
) -> APIScheduledDirectMessageDict:
    result = request(
        proxy,
        owner,
        "POST",
        API,
        upstream,
        body=urlencode(
            {
                "type": "direct",
                "to": json.dumps([peer.id]),
                "content": INITIAL,
                "scheduled_delivery_timestamp": when,
            }
        ),
    )
    id = json.loads(result[1])["scheduled_message_id"]
    assert type(id) is int and id > 0
    assert json.loads(result[1]) == {**OK, "scheduled_message_id": id}
    result_card = card(id, owner, peer, INITIAL, when)
    announce(events, {"op": "add", "scheduled_messages": [result_card]})
    return result_card


def edit(
    proxy: PrivateReadProxy,
    owner: Actor,
    peer: Actor,
    events: Events,
    id: int,
    content: str,
    when: int,
    upstream: str,
) -> APIScheduledDirectMessageDict:
    from zerver.models import ScheduledMessage

    result = request(
        proxy,
        owner,
        "PATCH",
        f"{WEB}/{id}",
        upstream,
        body=urlencode(
            {
                "content": content,
                "scheduled_delivery_timestamp": when,
                "read_by_sender": "invalid",
                "client": "ZulipMigration",
            }
        ),
    )
    assert json.loads(result[1]) == {
        **OK,
        "ignored_parameters_unsupported": ["client", "read_by_sender"],
    }
    row = ScheduledMessage.objects.select_related("sending_client").get(id=id)
    assert row.sending_client.name == "ZulipMobile" and row.read_by_sender
    result_card = card(id, owner, peer, content, when)
    announce(events, {"op": "update", "scheduled_message": result_card})
    return result_card


def reschedule(
    proxy: PrivateReadProxy,
    owner: Actor,
    peer: Actor,
    events: Events,
    id: int,
    when: int,
    upstream: str,
) -> tuple[ReadResult, ...]:
    from zerver.models import ScheduledMessage

    responses: list[ReadResult] = []
    for path in (API, WEB):
        detail = f"{path}/{id}?client=ZulipMigration"
        body = urlencode({"scheduled_delivery_timestamp": when})
        if path == API:
            body += "&client=unused&extra=1&extra=2&read_by_sender=false"
        denied = request(proxy, peer, "PATCH", detail, upstream, body=body, status=404)
        assert json.loads(denied[1]) == {
            "result": "error",
            "msg": "Scheduled message does not exist",
            "code": "BAD_REQUEST",
        }
        past = request(
            proxy,
            owner,
            "PATCH",
            detail,
            upstream,
            body=urlencode({"scheduled_delivery_timestamp": 1}),
            status=400,
        )
        assert json.loads(past[1]) == {
            "result": "error",
            "msg": "Scheduled delivery time must be in the future.",
            "code": "BAD_REQUEST",
        }
        ScheduledMessage.objects.filter(id=id).update(delivered=True)
        already_sent = request(proxy, owner, "PATCH", detail, upstream, body=body, status=400)
        assert json.loads(already_sent[1]) == {
            "result": "error",
            "msg": "Scheduled message was already sent",
            "code": "BAD_REQUEST",
        }
        if path == WEB:
            headers = {key: value for key, value in owner.web.items() if key != "X-CSRFToken"}
            forbidden, actual = proxy.observe(
                "PATCH",
                owner.host,
                {**headers, "Content-Type": "application/x-www-form-urlencoded"},
                detail,
                body=body,
            )
            assert (forbidden[0], actual) == (403, upstream)
            responses.append(forbidden)
        events.assert_empty()
        ScheduledMessage.objects.filter(id=id).update(
            delivered=False, failed=True, failure_message="Synthetic failure"
        )
        success = request(proxy, owner, "PATCH", detail, upstream, body=body)
        expected = {**OK, "ignored_parameters_unsupported": ["extra", "read_by_sender"]}
        assert json.loads(success[1]) == (expected if path == API else OK)
        row = ScheduledMessage.objects.select_related("sending_client").get(id=id)
        assert row.failure_message is None and row.sending_client.name == "ZulipMigration"
        assert row.read_by_sender
        announce(events, {"op": "update", "scheduled_message": card(id, owner, peer, EDITED, when)})
        responses.extend((denied, past, already_sent, success))
    return tuple(responses)


def cancel(proxy: PrivateReadProxy, owner: Actor, events: Events, id: int) -> None:
    from zerver.models import ScheduledMessage

    result = request(proxy, owner, "DELETE", f"{WEB}/{id}", proxy.django_address)
    assert json.loads(result[1]) == OK
    assert not ScheduledMessage.objects.filter(id=id).exists()
    announce(events, {"op": "remove", "scheduled_message_id": id})


def bot_edits(
    proxy: PrivateReadProxy,
    owner: Actor,
    peer: Actor,
    events: Events,
    when: int,
    upstream: str,
) -> list[ReadResult]:
    """Run with both human DM policies set to Nobody."""
    from zerver.models import ScheduledMessage, Subscription, UserProfile
    from zerver.models.recipients import get_direct_message_group

    account = UserProfile.objects.get(
        realm=owner.user.realm, is_active=True, bot_type=UserProfile.DEFAULT_BOT
    )
    assert not ScheduledMessage.objects.filter(sender=account).exists()
    results = []
    with actor(account) as bot:
        for author, recipient in ((bot, owner), (owner, bot)):
            notices = Events(events.channel, author)
            job = create(proxy, author, recipient, notices, when, upstream)
            id = job["scheduled_message_id"]
            detail = f"{API}/{id}"
            try:
                # First create the group as a bot. A human with the same
                # participants must still pass both organization policies.
                allowed = author.id == bot.id
                response = request(
                    proxy,
                    author,
                    "PATCH",
                    detail,
                    upstream,
                    body=urlencode({"to": json.dumps([recipient.id, peer.id]), "content": EDITED}),
                    status=200 if allowed else 400,
                )
                results.append(response)
                members = sorted([bot.id, owner.id, peer.id])
                group = get_direct_message_group(members)
                assert group is not None and group.recipient_id is not None
                assert (
                    sorted(
                        Subscription.objects.filter(
                            recipient_id=group.recipient_id, active=True, is_user_active=True
                        ).values_list("user_profile_id", flat=True)
                    )
                    == members
                )
                row = ScheduledMessage.objects.get(id=id, sender=author.user)
                if allowed:
                    assert row.recipient_id == group.recipient_id and row.content == EDITED
                    announce(notices, {"op": "update", "scheduled_message": row.to_dict()})
                else:
                    assert (
                        json.loads(response[1])["msg"]
                        == "Direct messages are disabled in this organization."
                    )
                    assert row.to_dict() == job
                    notices.assert_empty()
                    edit(proxy, owner, bot, notices, id, EDITED, when + 60, upstream)
            finally:
                request(proxy, author, "DELETE", detail, proxy.django_address)
                assert not ScheduledMessage.objects.filter(id=id).exists()
                announce(notices, {"op": "remove", "scheduled_message_id": id})
                events.count += notices.count
    return results


@contextmanager
def fresh_dm_group(owner: Actor, peer: Actor) -> Iterator[list[int]]:
    from zerver.models import UserProfile
    from zerver.models.recipients import get_direct_message_group

    others = list(
        UserProfile.objects.filter(realm=owner.user.realm, is_active=True, is_bot=False)
        .exclude(id__in=[owner.id, peer.id])
        .order_by("id")
        .values_list("id", flat=True)[:3]
    )
    assert len(others) == 3
    members = sorted([owner.id, peer.id, *others])
    assert get_direct_message_group(members) is None
    try:
        yield members
    finally:
        group = get_direct_message_group(members)
        if group is not None:
            assert group.recipient is not None
            group.recipient.delete()
            group.delete()


@contextmanager
def inactive_recipient(user: UserProfile) -> Iterator[None]:
    from zerver.actions.users import change_user_is_active

    assert user.is_active and not user.is_mirror_dummy
    change_user_is_active(user, False)
    try:
        yield
    finally:
        change_user_is_active(user, True)


def foreign_users(owner: Actor) -> tuple[UserProfile, UserProfile]:
    from zerver.models import UserProfile

    users = (
        UserProfile.objects.filter(is_active=True, realm__deactivated=False)
        .exclude(realm=owner.user.realm)
        .order_by("id")
    )
    bot = next(
        u
        for u in users
        if u.is_bot
        and u.delivery_email.lower() in settings.CROSS_REALM_BOT_EMAILS
        and u.email.lower() in settings.CROSS_REALM_BOT_EMAILS
    )
    outsider = next(
        u
        for u in users
        if not u.is_bot and u.delivery_email.lower() not in settings.CROSS_REALM_BOT_EMAILS
    )
    return bot, outsider


def cross_realm_edits(
    proxy: PrivateReadProxy, owner: Actor, events: Events, when: int, upstream: str
) -> list[ReadResult]:
    from zerver.models import ScheduledMessage, Subscription
    from zerver.models.recipients import get_direct_message_group

    bot, outsider = foreign_users(owner)
    members = sorted([bot.id, owner.id])
    assert get_direct_message_group(members) is None
    results = []
    fields = {"type": "direct", "scheduled_delivery_timestamp": when, "to": json.dumps([bot.id])}
    for ids, expected in (
        ([bot.id], "Message must not be empty"),
        ([bot.id, outsider.id], f"Invalid user ID {outsider.id}"),
    ):
        rejected = request(
            proxy,
            owner,
            "POST",
            WEB,
            upstream,
            status=400,
            body=urlencode({**fields, "to": json.dumps(ids), "content": ""}),
        )
        assert json.loads(rejected[1])["msg"] == expected
        results.append(rejected)
        assert get_direct_message_group(members) is None
        events.assert_empty()
    created = request(
        proxy, owner, "POST", API, upstream, body=urlencode({**fields, "content": INITIAL})
    )
    id = json.loads(created[1])["scheduled_message_id"]
    assert json.loads(created[1]) == {**OK, "scheduled_message_id": id}
    try:
        row = ScheduledMessage.objects.get(id=id, sender=owner.user)
        assert row.realm_id == owner.user.realm_id and row.to_dict()["to"] == [bot.id]
        assert row.content == INITIAL and row.rendered_content == f"<p>{INITIAL}</p>"
        group = get_direct_message_group(members)
        assert group is not None and row.recipient_id == group.recipient_id
        assert (
            list(
                Subscription.objects.filter(
                    recipient=row.recipient, active=True, is_user_active=True
                )
                .order_by("user_profile_id")
                .values_list("user_profile_id", flat=True)
            )
            == members
        )
        announce(events, {"op": "add", "scheduled_messages": [row.to_dict()]})
        denied = request(
            proxy,
            owner,
            "PATCH",
            f"{API}/{id}",
            upstream,
            status=400,
            body=urlencode({"to": json.dumps([outsider.id]), "content": "Forbidden"}),
        )
        assert json.loads(denied[1])["msg"] == f"Invalid user ID {outsider.id}"
        results.append(denied)
        row.refresh_from_db()
        assert row.content == INITIAL and row.recipient_id == group.recipient_id
        events.assert_empty()
        results.append(
            request(
                proxy, owner, "PATCH", f"{WEB}/{id}", upstream, body=urlencode({"content": EDITED})
            )
        )
        row.refresh_from_db()
        assert row.content == EDITED and row.to_dict()["to"] == [bot.id]
        announce(events, {"op": "update", "scheduled_message": row.to_dict()})
    finally:
        cancel(proxy, owner, events, id)
        group = get_direct_message_group(members)
        if group is not None:
            assert group.recipient is not None
            group.recipient.delete()
            group.delete()
    return results


def check_dm_permissions(
    proxy: PrivateReadProxy,
    owner: Actor,
    peer: Actor,
    events: Events,
    id: int,
    when: int,
    upstream: str,
) -> list[ReadResult]:
    from django.utils.timezone import now

    from zerver.models import Message, NamedUserGroup, ScheduledMessage, Subscription, UserProfile
    from zerver.models.groups import SystemGroups
    from zerver.models.recipients import get_direct_message_group

    row = ScheduledMessage.objects.get(id=id, sender=owner.user)
    realm = owner.user.realm
    original = (realm.direct_message_permission_group_id, realm.direct_message_initiator_group_id)
    groups = dict(NamedUserGroup.objects.filter(realm_for_sharding=realm).values_list("name", "id"))
    results = []

    def policy(permission: int, initiator: int) -> None:
        realm.direct_message_permission_group_id = permission
        realm.direct_message_initiator_group_id = initiator
        realm.save(
            update_fields=["direct_message_permission_group", "direct_message_initiator_group"]
        )

    def denied_new_group(reason: str) -> None:
        jobs = ScheduledMessage.objects.filter(sender=owner.user).order_by("id")
        before = list(jobs.values())
        with fresh_dm_group(owner, peer) as members:
            fields = {"to": json.dumps([*members, peer.id]), "content": "Denied group"}
            for path in (API, WEB):
                reply = request(
                    proxy,
                    owner,
                    "PATCH",
                    f"{path}/{id}",
                    upstream,
                    body=urlencode(fields),
                    status=400,
                )
                assert json.loads(reply[1])["msg"] == reason
                results.append(reply)
                assert get_direct_message_group(members) is None
                assert list(jobs.values()) == before
                events.assert_empty()
            for path in (WEB, API):
                reply = request(
                    proxy,
                    owner,
                    "POST",
                    path,
                    upstream,
                    body=urlencode(
                        {**fields, "type": "direct", "scheduled_delivery_timestamp": when}
                    ),
                    status=400,
                )
                assert json.loads(reply[1])["msg"] == reason
                results.append(reply)
                group = get_direct_message_group(members)
                assert group is not None and group.recipient is not None
                assert (
                    list(
                        Subscription.objects.filter(
                            recipient=group.recipient, active=True, is_user_active=True
                        )
                        .order_by("user_profile_id")
                        .values_list("user_profile_id", flat=True)
                    )
                    == members
                )
                assert list(jobs.values()) == before
                events.assert_empty()

    def attempt(content: str, error: str | None = None) -> None:
        before = row.to_dict()
        response = request(
            proxy,
            owner,
            "PATCH",
            f"{API}/{id}",
            upstream,
            body=urlencode({"content": content}),
            status=400 if error else 200,
        )
        results.append(response)
        row.refresh_from_db()
        if error is not None:
            assert json.loads(response[1])["msg"] == error
            assert row.to_dict() == before
            events.assert_empty()
        else:
            assert row.content == content
            announce(events, {"op": "update", "scheduled_message": row.to_dict()})

    try:
        policy(groups[SystemGroups.NOBODY], groups[SystemGroups.NOBODY])
        # Visibility and account status precede group creation and DM policy.
        with fresh_dm_group(owner, peer) as members, inactive_recipient(peer.user):
            inactive = f"'{peer.user.email}' is no longer using Zulip."
            attempt("Retained recipient", inactive)
            jobs = ScheduledMessage.objects.filter(sender=owner.user).order_by("id")
            before = list(jobs.values())
            other = UserProfile.objects.get(
                id=next(uid for uid in members if uid not in {owner.id, peer.id})
            )
            with inactive_recipient(other):
                first = next(uid for uid in set(members) if uid in {peer.id, other.id})
                email = peer.user.email if first == peer.id else other.email
                reply = request(
                    proxy,
                    owner,
                    "PATCH",
                    f"{WEB}/{id}",
                    upstream,
                    body=urlencode({"to": json.dumps(members)}),
                    status=400,
                )
                assert json.loads(reply[1])["msg"] == f"'{email}' is no longer using Zulip."
                results.append(reply)
                assert get_direct_message_group(members) is None
                assert list(jobs.values()) == before
                events.assert_empty()
            for path, target, content, expected in (
                (WEB, members, "Inactive", inactive),
                (API, members, "", "Message must not be empty"),
                (API, [*members, 999999999], "Missing", "Invalid user ID 999999999"),
            ):
                reply = request(
                    proxy,
                    owner,
                    "POST",
                    path,
                    upstream,
                    body=urlencode(
                        {
                            "type": "direct",
                            "to": json.dumps(target),
                            "content": content,
                            "scheduled_delivery_timestamp": when,
                        }
                    ),
                    status=400,
                )
                assert json.loads(reply[1])["msg"] == expected
                results.append(reply)
                assert get_direct_message_group(members) is None
                assert list(jobs.values()) == before
                events.assert_empty()
        denied_new_group("Direct messages are disabled in this organization.")
        results.extend(cross_realm_edits(proxy, owner, events, when, upstream))
        results.extend(bot_edits(proxy, owner, peer, events, when, upstream))
        attempt("Disabled", "Direct messages are disabled in this organization.")
        policy(groups[SystemGroups.OWNERS], groups[SystemGroups.EVERYONE])
        attempt("Restricted", "This conversation does not include any users who can authorize it.")
        policy(groups["hamletcharacters"], groups["hamletcharacters"])
        attempt("Custom group")
        policy(groups[SystemGroups.MEMBERS], groups[SystemGroups.NOBODY])
        denied_new_group("You do not have permission to initiate direct message conversations.")
        assert not Message.objects.filter(realm=realm, recipient=row.recipient).exists()
        attempt(
            "New conversation",
            "You do not have permission to initiate direct message conversations.",
        )
        history = Message.objects.create(
            realm=realm,
            sender=owner.user,
            recipient=row.recipient,
            sending_client=row.sending_client,
            subject=Message.DM_TOPIC,
            content="Synthetic conversation",
            date_sent=now(),
        )
        try:
            attempt("Existing conversation")
        finally:
            history.delete()
    finally:
        policy(*original)
    return results


def guest_edits(
    proxy: PrivateReadProxy, owner: Actor, events: Events, when: int, upstream: str
) -> list[ReadResult]:
    from zerver.models import Attachment, NamedUserGroup, ScheduledMessage, Stream, UserProfile
    from zerver.models.groups import SystemGroups
    from zerver.models.recipients import get_direct_message_group

    realm = owner.user.realm
    guest_user = UserProfile.objects.get(realm=realm, delivery_email="polonius@zulip.com")
    assert guest_user.is_guest and not ScheduledMessage.objects.filter(sender=guest_user).exists()
    hidden = UserProfile.objects.get(realm=realm, delivery_email="imported-user@zulip.com")
    original = realm.can_access_all_users_group_id
    realm.can_access_all_users_group_id = NamedUserGroup.objects.get(
        realm_for_sharding=realm,
        name=SystemGroups.MEMBERS,
    ).id
    realm.save(update_fields=["can_access_all_users_group"])
    try:
        with actor(guest_user) as guest:
            notices = Events(events.channel, guest)
            assert get_direct_message_group([guest.id, hidden.id]) is None
            denied = request(
                proxy,
                guest,
                "POST",
                API,
                upstream,
                body=urlencode(
                    {
                        "type": "direct",
                        "to": json.dumps([hidden.id]),
                        "content": INITIAL,
                        "scheduled_delivery_timestamp": when,
                    }
                ),
                status=400,
            )
            assert (
                json.loads(denied[1])["msg"]
                == "You do not have permission to access some of the recipients."
            )
            assert get_direct_message_group([guest.id, hidden.id]) is None
            notices.assert_empty()
            with inactive_recipient(hidden):
                inactive_denied = request(
                    proxy,
                    guest,
                    "POST",
                    WEB,
                    upstream,
                    body=urlencode(
                        {
                            "type": "direct",
                            "to": json.dumps([hidden.id]),
                            "content": INITIAL,
                            "scheduled_delivery_timestamp": when,
                        }
                    ),
                    status=400,
                )
                assert json.loads(inactive_denied[1]) == json.loads(denied[1])
                assert get_direct_message_group([guest.id, hidden.id]) is None
                notices.assert_empty()
            job = create(proxy, guest, owner, notices, when, upstream)
            id = job["scheduled_message_id"]
            attachment = Attachment.objects.create(
                realm=realm,
                owner=owner.user,
                file_name="public.txt",
                size=11,
                path_id=f"{realm.id}/synthetic/{id}/public.txt",
                is_realm_public=True,
            )
            try:
                link = f"@**|{owner.id}** [public](/user_uploads/{attachment.path_id})"
                detail = f"{WEB}/{id}"
                document = request(
                    proxy, guest, "PATCH", detail, upstream, body=urlencode({"content": link})
                )
                row = ScheduledMessage.objects.get(id=id, sender=guest_user)
                assert (
                    row.content == link
                    and not row.has_attachment
                    and not row.attachment_set.exists()
                )
                assert f'data-user-id="{owner.id}"' in row.rendered_content
                announce(notices, {"op": "update", "scheduled_message": row.to_dict()})
                public = Stream.objects.get(realm=realm, name="Denmark")
                not_subscribed = request(
                    proxy,
                    guest,
                    "PATCH",
                    detail,
                    upstream,
                    status=400,
                    body=urlencode({"type": "channel", "to": public.id, "topic": "Denied"}),
                )
                assert (
                    json.loads(not_subscribed[1])["msg"]
                    == "Not authorized to send to channel 'Denmark'"
                )
                notices.assert_empty()
                subscribed = Stream.objects.get(realm=realm, name="Verona")
                moved = request(
                    proxy,
                    guest,
                    "PATCH",
                    detail,
                    upstream,
                    body=urlencode(
                        {
                            "type": "channel",
                            "to": subscribed.id,
                            "topic": "Allowed",
                            "content": EDITED,
                        }
                    ),
                )
                row.refresh_from_db()
                assert row.stream_id == subscribed.id and row.content == EDITED
                announce(notices, {"op": "update", "scheduled_message": row.to_dict()})
                hidden_mention = request(
                    proxy,
                    guest,
                    "PATCH",
                    detail,
                    upstream,
                    body=urlencode({"content": f"@**|{hidden.id}**"}),
                )
                row.refresh_from_db()
                assert row.rendered_content == f"<p>@<strong>|{hidden.id}</strong></p>"
                announce(notices, {"op": "update", "scheduled_message": row.to_dict()})
                missing = " ".join(f"@**|{2_000_000_000 + i}**" for i in range(65))
                content = f"@**|{owner.id}** @_**|{hidden.id}** @*UnknownGroup* {missing}"
                mixed = request(
                    proxy,
                    guest,
                    "PATCH",
                    f"{API}/{id}",
                    upstream,
                    body=urlencode({"content": content}),
                )
                row.refresh_from_db()
                assert row.content == content and hidden.full_name not in row.rendered_content
                assert row.rendered_content.count("data-user-id") == 1
                assert f'data-user-id="{owner.id}"' in row.rendered_content
                assert (
                    f"@_<strong>|{hidden.id}</strong> @<em>UnknownGroup</em>"
                    in row.rendered_content
                )
                assert row.rendered_content.count("<strong>") == 66
                announce(notices, {"op": "update", "scheduled_message": row.to_dict()})
                references = "#**Denmark** #**core team>secret@۷** #**missing-channel** #**Verona**"
                guest_links = request(
                    proxy, guest, "PATCH", detail, upstream, body=urlencode({"content": references})
                )
                row.refresh_from_db()
                assert row.content == references
                assert row.rendered_content == (
                    "<p>#<strong>Denmark</strong> #<strong>core team&gt;secret@۷</strong> "
                    "#<strong>missing-channel</strong> "
                    f'<a class="stream" data-stream-id="{subscribed.id}" '
                    f'href="/#narrow/channel/{subscribed.id}-Verona">#Verona</a></p>'
                )
                announce(notices, {"op": "update", "scheduled_message": row.to_dict()})
            finally:
                attachment.delete()
                cancel(proxy, guest, notices, id)
            events.count += notices.count
            return [
                denied,
                inactive_denied,
                document,
                not_subscribed,
                moved,
                hidden_mention,
                mixed,
                guest_links,
            ]
    finally:
        realm.can_access_all_users_group_id = original
        realm.save(update_fields=["can_access_all_users_group"])


def invalid_inputs(
    proxy: PrivateReadProxy,
    owner: Actor,
    peer: Actor,
    events: Events,
    when: int,
    upstream: str,
    id: int,
    *,
    channel: bool,
) -> list[ReadResult]:
    from zerver.models import ScheduledMessage

    jobs = ScheduledMessage.objects.filter(sender__in=(owner.user, peer.user)).order_by("id")
    before = list(jobs.values())
    replies = []
    if channel:
        cases = [
            (
                "type=channel&scheduled_delivery_timestamp=1",
                "Recipient required when updating type of scheduled message.",
            ),
            (
                "type=stream&to=[]&scheduled_delivery_timestamp=1",
                "Topic required when updating scheduled message type to channel.",
            ),
            ("to=[]", "Invalid data type for channel ID"),
            ("type=direct&to=10", "Invalid data type for recipients"),
            ("topic=bad%07topic&content=", "Invalid character in topic, at position 4!"),
            ("to=0&content=%00", "Message must not contain null bytes"),
        ]
        creates = [
            ("type=channel&to=[]", "Invalid data type for channel ID"),
            ("type=stream&to=10", "Missing topic"),
        ]
        destination = "type=channel&to=0&topic=Test"
    else:
        missing = [999999999, 999999998, peer.id, 999999999]
        reason = f"Invalid user ID {next(uid for uid in set(missing) if uid != peer.id)}"
        invalid = urlencode({"to": json.dumps(missing)})
        # Include repeated IDs and enough collisions to exercise several
        # table resizes before Django selects the first missing user.
        many = [1_000_000_000 + 32 * i for i in reversed(range(1536))]
        many += [peer.id, *many[:50]]
        first = next(uid for uid in set(many) if uid != peer.id)
        many_invalid = urlencode({"to": json.dumps(many)})
        cases = [
            ("", "Nothing to change"),
            (f"{invalid}&content=", reason),
            (f"{many_invalid}&content=", f"Invalid user ID {first}"),
            ("to=[-1,-2]&content=Test", f"Invalid user ID {next(iter({-1, -2}))}"),
            ("type=private", "Recipient required when updating type of scheduled message."),
            ("to=[]", "Message must have recipients"),
            (
                "type=direct&to=10&scheduled_delivery_timestamp=1",
                "Scheduled delivery time must be in the future.",
            ),
        ]
        creates = [
            ("type=private&to=10", "Invalid data type for recipients"),
            ("type=direct&to=[]", "Message must have recipients"),
            (f"type=direct&{invalid}", reason),
            (f"type=direct&{many_invalid}", f"Invalid user ID {first}"),
        ]
        destination = f"type=direct&to=[{peer.id}]"
    bad_content = [
        ("content=", "Message must not be empty"),
        ("content=%0A%1C%20", "Message must not be empty"),
        ("content=abc%00def", "Message must not contain null bytes"),
    ]
    for path in (API, WEB):
        # typed_endpoint validates parameters before checking job ownership,
        # recipient shape or delivery time, in a different order for each verb.
        bad_type = "Invalid type: Value error, Not in the list of possible values"
        invalid_forms = (
            [
                (
                    "PATCH",
                    "topic=one&subject=two",
                    "Can't decide between 'topic' and 'subject' arguments",
                ),
                (
                    "POST",
                    "type=stream&to=0&content=x&topic=a&subject=b&scheduled_delivery_timestamp=1",
                    "Can't decide between 'topic' and 'subject' arguments",
                ),
            ]
            if channel
            else [
                ("POST", "type=bad&to=bad", "Missing 'content' argument"),
                ("POST", "content=x&read_by_sender=bad", "read_by_sender is not valid JSON"),
                ("POST", "content=x&read_by_sender=1&to=bad", "read_by_sender is not a boolean"),
                ("POST", "content=x&type=bad", "Missing 'to' argument"),
                ("POST", "content=x&type=bad&to=x", "to is not valid JSON"),
                ("POST", "content=x&to=[]", "Missing 'type' argument"),
                ("POST", "content=x&to=[]&type=bad&scheduled_delivery_timestamp=1", bad_type),
                (
                    "POST",
                    "content=x&to=[]&type=direct",
                    "Missing 'scheduled_delivery_timestamp' argument",
                ),
                ("PATCH", "type=bad&to=bad&scheduled_delivery_timestamp=x", bad_type),
                (
                    "PATCH",
                    "scheduled_delivery_timestamp=bad&to=bad",
                    "scheduled_delivery_timestamp is not valid JSON",
                ),
                (
                    "PATCH",
                    "scheduled_delivery_timestamp=true",
                    "scheduled_delivery_timestamp is not an integer",
                ),
                ("PATCH", "to=[1,]", "to is not valid JSON"),
                (
                    "PATCH",
                    "to=[1,false]&scheduled_delivery_timestamp=1",
                    'to["int"] is not an integer',
                ),
                ("PATCH", "to=null", 'to["int"] is not an integer'),
            ]
        )
        for verb, fields, reason in invalid_forms:
            response = request(
                proxy,
                owner,
                verb,
                path if verb == "POST" else f"{path}/{id}",
                upstream,
                body=fields,
                status=400,
            )
            assert json.loads(response[1])["msg"] == reason, (fields, response[1])
            replies.append(response)
        for fields, reason in cases + bad_content:
            response = request(
                proxy, owner, "PATCH", f"{path}/{id}", upstream, body=fields, status=400
            )
            assert json.loads(response[1])["msg"] == reason, fields
            replies.append(response)
        for fields, reason in [(f"{fields}&content=Test", reason) for fields, reason in creates] + [
            (f"{destination}&{fields}", reason) for fields, reason in bad_content
        ]:
            response = request(
                proxy,
                owner,
                "POST",
                path,
                upstream,
                body=f"{fields}&scheduled_delivery_timestamp={when}",
                status=400,
            )
            assert json.loads(response[1])["msg"] == reason, fields
            replies.append(response)
        # A foreign job hides even the stored recipient type.
        replies.append(
            request(proxy, peer, "PATCH", f"{path}/{id}", upstream, body="to=[]", status=404)
        )
    assert list(jobs.values()) == before
    events.assert_empty()
    return replies


@contextmanager
def expect_bot_alert(
    bot: Actor, notices: Events, alerts: list[dict[str, object]], *, empty: bool
) -> Iterator[None]:
    from django.core.cache import cache
    from django.utils.timezone import now

    from zerver.lib.cache import (
        KEY_PREFIX,
        to_dict_cache_key_id,
        user_profile_narrow_by_id_cache_key,
    )
    from zerver.lib.message import access_message
    from zerver.lib.message_cache import MessageDict
    from zerver.models import MutedUser, UserMessage
    from zerver.models.recipients import get_direct_message_group
    from zerver.models.users import get_system_bot

    owner = bot.user.bot_owner
    assert owner is not None
    sender = get_system_bot(settings.NOTIFICATION_BOT, owner.realm_id)
    members = sorted([owner.id, sender.id])
    existing = get_direct_message_group(members)
    profile_key = KEY_PREFIX + user_profile_narrow_by_id_cache_key(bot.user.id)
    cache.set(profile_key, bot.user)
    assert cache.get(profile_key) is not None
    before = now()
    yield
    group = get_direct_message_group(members)
    assert group is not None and group.recipient is not None
    envelope = notices.next()
    event, users = envelope["event"], envelope["users"]
    assert isinstance(event, dict) and event["type"] == "message"
    alert = access_message(owner, event["message"], is_modifying_message=False)
    assert alert.realm_id == owner.realm_id and alert.sender_id == sender.id
    assert alert.recipient_id == group.recipient_id and alert.date_sent >= before
    try:
        assert cache.get(profile_key) is None
        assert (
            cache.get(KEY_PREFIX + to_dict_cache_key_id(alert.id))
            == MessageDict.messages_to_encoded_cache([alert], owner.realm_id)[alert.id]
        )
        assert event["message_dict"] == MessageDict.wide_dict(alert)
        muted = MutedUser.objects.filter(user_profile=owner, muted_user=sender).exists()
        assert dict(
            UserMessage.objects.filter(message=alert).values_list("user_profile_id", "flags")
        ) == {
            owner.id: 2049 if muted else 2048,
            sender.id: 2048,
        }
        assert bot.user.delivery_email in alert.content
        assert ("#**Denmark**" if empty else "channel ID 0") in alert.content
        assert alert.has_link == empty and not alert.has_attachment and not alert.has_image
        assert alert.subject == "\x07" and alert.sending_client.name == "Internal"
        assert not alert.is_channel_message and alert.rendered_content_version == 1
        # Compare the complete Tornado envelope across both listeners. Only
        # the newly allocated database IDs and send time may differ.
        message = event["message_dict"]
        for key in ("id", "recipient_type_id", "recipient_id", "timestamp"):
            del message[key]
        del event["message"]
        alerts.append(envelope)
        assert isinstance(users, list) and sorted(user["id"] for user in users) == members
        notices.count += 1
        bot.user.refresh_from_db(fields=["last_reminder"])
        assert bot.user.last_reminder is not None and bot.user.last_reminder >= before
    finally:
        alert.delete()
        if existing is None:
            group.recipient.delete()
            group.delete()


def expired_bot_alert(
    proxy: PrivateReadProxy,
    bot: Actor,
    notices: Events,
    body: str,
    upstream: str,
    alerts: list[dict[str, object]],
) -> ReadResult:
    from zerver.models import ScheduledMessage

    with expect_bot_alert(bot, notices, alerts, empty=False):
        result = request(
            proxy, bot, "POST", API, alert_upstream(proxy, upstream), body=body, status=400
        )
    assert json.loads(result[1])["code"] == "STREAM_DOES_NOT_EXIST"
    assert not ScheduledMessage.objects.filter(sender=bot.user).exists()
    notices.assert_empty()
    return result


def bot_channel_edits(
    proxy: PrivateReadProxy,
    owner: Actor,
    events: Events,
    when: int,
    upstream: str,
    alerts: list[dict[str, object]],
) -> list[ReadResult]:
    from datetime import timedelta

    from django.utils.timezone import now

    from zerver.models import (
        Message,
        MutedUser,
        NamedUserGroup,
        ScheduledMessage,
        Stream,
        Subscription,
        UserProfile,
    )
    from zerver.models.groups import SystemGroups
    from zerver.models.users import get_system_bot

    realm = owner.user.realm
    account = UserProfile.objects.get(realm=realm, is_active=True, bot_type=UserProfile.DEFAULT_BOT)
    assert account.bot_owner is not None and account.bot_owner.is_realm_owner
    assert not ScheduledMessage.objects.filter(sender=account).exists()
    stream = Stream.objects.get(realm=realm, name="core team", invite_only=True)
    assert stream.recipient_id is not None
    subscribed = Subscription.objects.filter(recipient_id=stream.recipient_id, active=True)
    assert subscribed.filter(user_profile=account.bot_owner).exists()
    assert not subscribed.filter(user_profile=account).exists()
    groups = dict(NamedUserGroup.objects.filter(realm_for_sharding=realm).values_list("name", "id"))
    owners = groups[SystemGroups.OWNERS]
    nobody = groups[SystemGroups.NOBODY]
    original = stream.can_send_message_group_id, stream.can_create_topic_group_id
    reminder = account.last_reminder
    responses = []

    def policy(send: int, create: int) -> None:
        stream.can_send_message_group_id, stream.can_create_topic_group_id = send, create
        stream.save(update_fields=["can_send_message_group", "can_create_topic_group"])

    try:
        policy(owners, owners)
        # A first alert should suppress both a repeated missing-channel
        # error and a successful edit targeting an empty channel.
        assert UserProfile.BOT_OWNER_STREAM_ALERT_WAITPERIOD == 1
        account.last_reminder = now() - timedelta(minutes=2)
        account.save(update_fields=["last_reminder"])
        with actor(account) as bot:
            notices = Events(events.channel, bot)
            fields = {
                "type": "channel",
                "topic": "Scheduled bot",
                "content": INITIAL,
                "scheduled_delivery_timestamp": when,
            }
            messages = Message.objects.filter(realm=realm).count()
            missing_body = urlencode({**fields, "to": 0})
            responses.append(expired_bot_alert(proxy, bot, notices, missing_body, upstream, alerts))
            missing = request(proxy, bot, "POST", API, upstream, body=missing_body, status=400)
            assert json.loads(missing[1])["code"] == "STREAM_DOES_NOT_EXIST"
            assert Message.objects.filter(realm=realm).count() == messages
            notices.assert_empty()
            responses.append(missing)
            result = request(
                proxy, bot, "POST", API, upstream, body=urlencode({**fields, "to": stream.id})
            )
            id = json.loads(result[1])["scheduled_message_id"]
            detail = f"{API}/{id}"
            try:
                row = ScheduledMessage.objects.get(id=id, sender=account)
                assert row.stream_id == stream.id and row.content == INITIAL
                announce(notices, {"op": "add", "scheduled_messages": [row.to_dict()]})
                for send, create, error in [
                    (nobody, owners, "You do not have permission to post in this channel."),
                    (
                        owners,
                        nobody,
                        "You do not have permission to create new topics in this channel.",
                    ),
                    (owners, owners, ""),
                ]:
                    policy(send, create)
                    reply = request(
                        proxy,
                        bot,
                        "PATCH",
                        detail,
                        upstream,
                        body=urlencode({"content": EDITED}),
                        status=400 if error else 200,
                    )
                    assert json.loads(reply[1])["msg"] == error
                    responses.append(reply)
                    row.refresh_from_db()
                    if error:
                        assert row.content == INITIAL
                        notices.assert_empty()
                    else:
                        assert row.content == EDITED
                        announce(notices, {"op": "update", "scheduled_message": row.to_dict()})
                # Empty public channels have the same owner-alert limit.
                public = Stream.objects.get(realm=realm, name="Denmark")
                assert public.recipient_id is not None and not public.invite_only
                active_ids = list(
                    Subscription.objects.filter(
                        recipient_id=public.recipient_id, active=True
                    ).values_list("id", flat=True)
                )
                active = Subscription.objects.filter(id__in=active_ids)
                try:
                    active.update(active=False)
                    reply = request(
                        proxy,
                        bot,
                        "PATCH",
                        detail,
                        upstream,
                        body=urlencode({"to": public.id, "content": "Empty channel"}),
                    )
                    responses.append(reply)
                    row.refresh_from_db()
                    assert row.stream_id == public.id and row.content == "Empty channel"
                    announce(notices, {"op": "update", "scheduled_message": row.to_dict()})
                    assert Message.objects.filter(realm=realm).count() == messages
                    assert (
                        UserProfile.objects.get(id=account.id).last_reminder
                        == account.last_reminder
                    )
                    account.last_reminder = now() - timedelta(minutes=2)
                    account.save(update_fields=["last_reminder"])
                    with expect_bot_alert(bot, notices, alerts, empty=True):
                        reply = request(
                            proxy,
                            bot,
                            "PATCH",
                            detail,
                            alert_upstream(proxy, upstream),
                            body=urlencode({"to": public.id, "content": "Updated empty channel"}),
                        )
                    responses.append(reply)
                    row.refresh_from_db()
                    assert row.stream_id == public.id and row.content == "Updated empty channel"
                    announce(notices, {"op": "update", "scheduled_message": row.to_dict()})
                    account.last_reminder = now() - timedelta(minutes=2)
                    account.save(update_fields=["last_reminder"])
                    muted = MutedUser.objects.create(
                        user_profile=account.bot_owner,
                        muted_user=get_system_bot(settings.NOTIFICATION_BOT, realm.id),
                    )
                    try:
                        with expect_bot_alert(bot, notices, alerts, empty=True):
                            created = request(
                                proxy,
                                bot,
                                "POST",
                                API,
                                alert_upstream(proxy, upstream),
                                body=urlencode({**fields, "to": public.id}),
                            )
                    finally:
                        muted.delete()
                    extra_id = json.loads(created[1])["scheduled_message_id"]
                    try:
                        extra = ScheduledMessage.objects.get(id=extra_id, sender=account)
                        assert extra.stream_id == public.id and extra.content == INITIAL
                        announce(notices, {"op": "add", "scheduled_messages": [extra.to_dict()]})
                    finally:
                        request(proxy, bot, "DELETE", f"{API}/{extra_id}", proxy.django_address)
                        announce(notices, {"op": "remove", "scheduled_message_id": extra_id})
                    # A refused POST still commits the internal notification.
                    account.last_reminder = now() - timedelta(minutes=2)
                    account.save(update_fields=["last_reminder"])
                    previous_group = public.can_send_message_group_id
                    try:
                        public.can_send_message_group_id = nobody
                        public.save(update_fields=["can_send_message_group"])
                        with expect_bot_alert(bot, notices, alerts, empty=True):
                            rejected = request(
                                proxy,
                                bot,
                                "POST",
                                API,
                                alert_upstream(proxy, upstream),
                                body=urlencode({**fields, "to": public.id}),
                                status=400,
                            )
                        assert (
                            json.loads(rejected[1])["msg"]
                            == "You do not have permission to post in this channel."
                        )
                        assert list(ScheduledMessage.objects.filter(sender=account)) == [row]
                        notices.assert_empty()
                        responses.append(rejected)
                    finally:
                        public.can_send_message_group_id = previous_group
                        public.save(update_fields=["can_send_message_group"])
                finally:
                    active.update(active=True)
                account.last_reminder = now() - timedelta(minutes=2)
                account.save(update_fields=["last_reminder"])
                failed_edit = request(
                    proxy,
                    bot,
                    "PATCH",
                    detail,
                    alert_upstream(proxy, upstream),
                    body=urlencode({"to": 0, "content": "Missing channel"}),
                    status=400,
                )
                assert json.loads(failed_edit[1])["code"] == "STREAM_DOES_NOT_EXIST"
                row.refresh_from_db()
                assert row.stream_id == public.id and row.content == "Updated empty channel"
                assert UserProfile.objects.get(id=account.id).last_reminder == account.last_reminder
                assert Message.objects.filter(realm=realm).count() == messages
                notices.assert_empty()
                responses.append(failed_edit)
            finally:
                request(proxy, bot, "DELETE", detail, proxy.django_address)
                assert not ScheduledMessage.objects.filter(id=id).exists()
                announce(notices, {"op": "remove", "scheduled_message_id": id})
                events.count += notices.count
    finally:
        policy(*original)
        account.last_reminder = reminder
        account.save(update_fields=["last_reminder"])
    return responses


def take_thumbnail(events: Events, image_id: int, path: str) -> bool:
    channel = events.channel
    method, properties, payload = channel.basic_get("thumbnail", auto_ack=False)
    if method is None:
        return False
    assert properties is not None and properties.delivery_mode == 2
    assert not method.redelivered and method.delivery_tag is not None
    assert payload is not None and json.loads(payload) == {"id": image_id, "path_id": path}
    channel.basic_ack(method.delivery_tag)
    return True


@contextmanager
def mention_batch(subgroup: NamedUserGroup, nobody: int) -> Iterator[list[NamedUserGroup]]:
    from zerver.models import GroupGroupMembership, NamedUserGroup, UserGroup

    realm = subgroup.realm
    policy = UserGroup.objects.create(realm=realm)
    batch: list[NamedUserGroup] = []
    try:
        GroupGroupMembership.objects.create(supergroup=policy, subgroup=subgroup)
        batch.extend(
            NamedUserGroup.objects.create(
                name=f"scheduled-mention-{index}",
                realm=realm,
                realm_for_sharding=realm,
                can_add_members_group_id=nobody,
                can_join_group_id=nobody,
                can_leave_group_id=nobody,
                can_manage_group_id=nobody,
                can_remove_members_group_id=nobody,
                can_mention_group_id=policy.id if index % 2 else subgroup.id,
            )
            for index in range(18)
        )
        yield batch
    finally:
        NamedUserGroup.objects.filter(id__in=[g.id for g in batch]).delete()
        policy.delete()


def channel_edits(
    proxy: PrivateReadProxy,
    owner: Actor,
    peer: Actor,
    events: Events,
    when: int,
    upstream: str,
) -> list[ReadResult]:
    from django.utils.timezone import now

    from zerver.lib.stream_subscription import num_subscribers_for_stream_id
    from zerver.models import (
        Attachment,
        Client,
        ImageAttachment,
        Message,
        NamedUserGroup,
        Reaction,
        Realm,
        RealmFilter,
        ScheduledMessage,
        Stream,
        Subscription,
        UserMessage,
        UserProfile,
    )
    from zerver.models.groups import SystemGroups
    from zerver.models.streams import StreamTopicsPolicyEnum

    public = Stream.objects.get(realm=owner.user.realm, name="Denmark")
    private = Stream.objects.get(realm=owner.user.realm, name="core team")
    result = request(
        proxy,
        owner,
        "POST",
        API,
        upstream,
        body=urlencode(
            {
                "type": "channel",
                "to": public.id,
                "topic": " (no topic) ",
                "content": "Channel **message**",
                "scheduled_delivery_timestamp": when,
            }
        ),
    )
    id = json.loads(result[1])["scheduled_message_id"]
    row = ScheduledMessage.objects.get(id=id, sender=owner.user)
    assert row.stream_id == public.id and row.recipient_id == public.recipient_id
    assert (
        row.topic_name() == "" and row.rendered_content == "<p>Channel <strong>message</strong></p>"
    )
    announce(events, {"op": "add", "scheduled_messages": [row.to_dict()]})
    responses = invalid_inputs(proxy, owner, peer, events, when, upstream, id, channel=True)

    def update(path: str, **fields: str | int) -> ScheduledMessage:
        response = request(proxy, owner, "PATCH", f"{path}/{id}", upstream, body=urlencode(fields))
        assert json.loads(response[1]) == OK
        responses.append(response)
        updated = ScheduledMessage.objects.get(id=id, sender=owner.user)
        announce(events, {"op": "update", "scheduled_message": updated.to_dict()})
        return updated

    def denied(reason: str, *, topic: str = "Synthetic new topic", path: str = API) -> None:
        before = row.to_dict()
        response = request(
            proxy,
            owner,
            "PATCH",
            f"{path}/{id}",
            upstream,
            body=urlencode({"topic": topic, "content": "Denied"}),
            status=400,
        )
        assert json.loads(response[1])["msg"] == reason
        row.refresh_from_db()
        assert row.to_dict() == before
        events.assert_empty()
        responses.append(response)

    def group_mentions(groups: dict[str, int]) -> None:
        group = NamedUserGroup.objects.get(id=groups["hamletcharacters"])
        # Alternate direct and inherited policies, then revoke only
        # the final one and verify that no part of the edit is saved.
        with mention_batch(group, groups[SystemGroups.NOBODY]) as batch:
            content = " ".join(f"@*{g.name}*" for g in batch)
            job = update(WEB, content=content)
            spans = " ".join(
                f'<span class="user-group-mention" data-user-group-id="{g.id}">@{g.name}</span>'
                for g in batch
            )
            assert job.rendered_content == f"<p>{spans}</p>"
            before_job = job.to_dict()
            last = batch[-1]
            last.can_mention_group_id = groups[SystemGroups.NOBODY]
            last.save(update_fields=["can_mention_group"])
            reply = request(
                proxy,
                owner,
                "PATCH",
                f"{API}/{id}",
                upstream,
                body=urlencode({"content": "Edited " + content}),
                status=400,
            )
            assert (
                json.loads(reply[1])["msg"]
                == f"You are not allowed to mention user group '{last.name}'."
            )
            responses.append(reply)
            job.refresh_from_db()
            assert job.to_dict() == before_job
            events.assert_empty()

        original_permission = group.can_mention_group_id
        assert not group.deactivated
        raw = f"@*{group.name}*"
        active = (
            f'<span class="user-group-mention" data-user-group-id="{group.id}">@{group.name}</span>'
        )
        silent = f'<span class="user-group-mention silent" data-user-group-id="{group.id}">{group.name}</span>'
        try:
            group.can_mention_group_id = group.id
            group.save(update_fields=["can_mention_group"])
            job = update(WEB, content=raw)
            assert job.rendered_content == f"<p>{active}</p>"
            spoiler = f"~~~spoiler **Details**\nHello {raw}\n~~~"
            job = update(API, content=spoiler)
            assert job.rendered_content == (
                '<div class="spoiler-block"><div class="spoiler-header">\n'
                "<p><strong>Details</strong></p>\n"
                '</div><div class="spoiler-content" aria-hidden="true">\n'
                f"<p>Hello {active}</p>\n</div></div>"
            )
            group.can_mention_group_id = groups[SystemGroups.NOBODY]
            group.save(update_fields=["can_mention_group"])
            before = list(ScheduledMessage.objects.filter(sender=owner.user).values())
            denials: list[tuple[str, str, dict[str, str | int]]] = [
                (
                    "POST",
                    API,
                    {
                        "type": "direct",
                        "to": json.dumps([peer.id]),
                        "scheduled_delivery_timestamp": when,
                        "content": "Hello " + raw,
                    },
                ),
                ("PATCH", f"{WEB}/{id}", {"content": "Hello " + raw}),
                ("PATCH", f"{API}/{id}", {"content": spoiler}),
                ("PATCH", f"{API}/{id}", {"type": "direct", "to": json.dumps([peer.id])}),
            ]
            for method, route, params in denials:
                reply = request(
                    proxy,
                    owner,
                    method,
                    route,
                    upstream,
                    body=urlencode(params),
                    status=400,
                )
                assert json.loads(reply[1]) == {
                    "result": "error",
                    "code": "BAD_REQUEST",
                    "msg": f"You are not allowed to mention user group '{group.name}'.",
                }
                assert list(ScheduledMessage.objects.filter(sender=owner.user).values()) == before
                responses.append(reply)
                events.assert_empty()
            job = update(API, content=f"@_*{group.name}*\n> {raw}")
            assert (
                job.rendered_content
                == f"<p>{silent}</p>\n<blockquote>\n<p>{silent}</p>\n</blockquote>"
            )
            group.deactivated = True
            group.save(update_fields=["deactivated"])
            job = update(WEB, content=raw)
            assert job.rendered_content == f"<p>{silent}</p>"
        finally:
            group.deactivated = False
            group.can_mention_group_id = original_permission
            group.save(update_fields=["deactivated", "can_mention_group"])

        # Rendering happens in a worker thread with the default locale.
        # API errors, on the other hand, refer to the raw group name.
        localized = replace(owner, web={**owner.web, "Accept-Language": "fa"})
        names = SystemGroups.GROUP_DISPLAY_NAME_MAP
        content = " ".join(f"@_*{name}*" for name in names)
        reply = request(
            proxy, localized, "PATCH", f"{WEB}/{id}", upstream, body=urlencode({"content": content})
        )
        assert json.loads(reply[1]) == OK
        responses.append(reply)
        job.refresh_from_db()
        spans = " ".join(
            f'<span class="user-group-mention silent" data-user-group-id="{groups[name]}">{label}</span>'
            for name, label in names.items()
        )
        assert job.rendered_content == f"<p>{spans}</p>", job.rendered_content
        announce(events, {"op": "update", "scheduled_message": job.to_dict()})
        before_job = job.to_dict()
        reply = request(
            proxy,
            owner,
            "PATCH",
            f"{API}/{id}",
            upstream,
            body=urlencode({"content": "@*role:everyone*"}),
            status=400,
        )
        assert (
            json.loads(reply[1])["msg"]
            == "You are not allowed to mention user group 'role:everyone'."
        )
        responses.append(reply)
        job.refresh_from_db()
        assert job.to_dict() == before_job
        events.assert_empty()

    def wildcard_edits(groups: dict[str, int]) -> None:
        # The threshold includes the sender for topic mentions, and
        # counts distinct participants including people who only reacted.
        realm = public.realm
        limit = Realm.WILDCARD_MENTION_THRESHOLD
        fill = limit - num_subscribers_for_stream_id(public.id)
        assert public.recipient is not None and 0 <= fill < limit
        previous = realm.can_mention_many_users_group_id
        topic = f"Wildcard {secrets.token_hex(5)}"
        users = []
        for i in range(limit):
            address = f"wildcard-{secrets.token_hex(6)}@zulip.testserver"
            users.append(
                UserProfile(
                    realm=realm,
                    email=address,
                    delivery_email=address,
                    password="!",
                    full_name=f"Wildcard fixture {i}",
                    date_joined=now(),
                )
            )
        UserProfile.objects.bulk_create(users)
        try:
            realm.can_mention_many_users_group_id = groups[SystemGroups.NOBODY]
            realm.save(update_fields=["can_mention_many_users_group"])
            Subscription.objects.bulk_create(
                [
                    Subscription(user_profile=user, recipient=public.recipient, is_user_active=True)
                    for user in users[:fill]
                ]
            )
            msg = Message.objects.create(
                realm=realm,
                sender=users[0],
                recipient=public.recipient,
                sending_client=Client.objects.get(name="website"),
                subject=topic.upper(),
                content="Synthetic topic",
                date_sent=now(),
                is_channel_message=True,
            )
            # One author, thirteen other participants and the sender.
            # The author's own reaction does not increase this count.
            Reaction.objects.bulk_create(
                [
                    Reaction(message=msg, user_profile=user, emoji_name="smile", emoji_code="1f604")
                    for user in users[:-1]
                ]
            )
            both = "@**channel** @**topic**"
            row = update(WEB, topic=topic, content=both)
            assert "channel-wildcard-mention" in row.rendered_content
            assert "topic-mention" in row.rendered_content
            Subscription.objects.create(
                user_profile=users[fill], recipient=public.recipient, is_user_active=True
            )
            Reaction.objects.create(
                message=msg, user_profile=users[-1], emoji_name="smile", emoji_code="1f604"
            )
            # Creation renders before entering the save transaction, so
            # a pending image still gets a job on a wildcard rejection.
            # An edit rolls back that same job.
            path_id = f"{realm.id}/synthetic/{secrets.token_hex(6)}/pending.png"
            image = ImageAttachment.objects.create(
                realm=realm,
                path_id=path_id,
                content_type="image/png",
                original_width_px=240,
                original_height_px=120,
                frames=1,
            )
            try:
                channel = events.channel
                assert (
                    channel.queue_declare(queue="thumbnail", durable=True).method.message_count == 0
                )
                raw = f"@**all** [image](/user_uploads/{path_id})"
                before_jobs = list(ScheduledMessage.objects.filter(sender=owner.user).values())
                for method, route, fields in [
                    (
                        "POST",
                        API,
                        {
                            "type": "channel",
                            "topic": topic,
                            "to": public.id,
                            "scheduled_delivery_timestamp": when,
                        },
                    ),
                    ("PATCH", f"{WEB}/{id}", {}),
                ]:
                    reply = request(
                        proxy,
                        owner,
                        method,
                        route,
                        upstream,
                        body=urlencode({**fields, "content": raw}),
                        status=400,
                    )
                    assert json.loads(reply[1])["code"] == "STREAM_WILDCARD_MENTION_NOT_ALLOWED"
                    responses.append(reply)
                    if method == "POST":
                        wait_until(lambda: take_thumbnail(events, image.id, path_id))
                    assert not take_thumbnail(events, image.id, path_id)
                    assert (
                        list(ScheduledMessage.objects.filter(sender=owner.user).values())
                        == before_jobs
                    )
                    events.assert_empty()
            finally:
                image.delete()
            for route, content, code in [(API, both, "STREAM"), (WEB, "@**topic**", "TOPIC")]:
                before_denial = row.to_dict()
                reply = request(
                    proxy,
                    owner,
                    "PATCH",
                    f"{route}/{id}",
                    upstream,
                    body=urlencode({"content": content}),
                    status=400,
                )
                assert json.loads(reply[1])["code"] == f"{code}_WILDCARD_MENTION_NOT_ALLOWED", reply
                responses.append(reply)
                row.refresh_from_db()
                assert row.to_dict() == before_denial
                events.assert_empty()
            row = update(API, content="> " + both)
            assert row.rendered_content.count(" silent") == 2
            row = update(WEB, content=f"Before\n~~~quoted\n{both}\n\n**متن**\n~~~\nAfter")
            assert row.rendered_content.count(" silent") == 2
            assert row.rendered_content.startswith("<p>Before</p>\n<blockquote>\n")
            assert row.rendered_content.endswith(
                "<p><strong>متن</strong></p>\n</blockquote>\n<p>After</p>"
            )
            row = update(
                WEB, content="Before\n````quote\nIntro\n\n```text\na < b\n```\n````\nAfter"
            )
            assert row.rendered_content == (
                "<p>Before</p>\n<blockquote>\n<p>Intro</p>\n"
                '<p><div class="codehilite" data-code-language="Text only">'
                "<pre><span></span><code>a &lt; b\n</code></pre></div><br>\n</p>\n"
                "</blockquote>\n<p>After</p>"
            )
            row = update(
                API,
                content='```json-object\n{\n  "name": "雪&<", "on": true, "p": [1, -2.5e6, null]\n}\n```',
            )
            assert row.rendered_content == (
                '<div class="codehilite" data-code-language="JSON"><pre><span></span><code>'
                '<span class="p">{</span>\n<span class="w">  </span>'
                '<span class="nt">"name"</span><span class="p">:</span><span class="w"> </span>'
                '<span class="s2">"雪&amp;&lt;"</span><span class="p">,</span><span class="w"> </span>'
                '<span class="nt">"on"</span><span class="p">:</span><span class="w"> </span>'
                '<span class="kc">true</span><span class="p">,</span><span class="w"> </span>'
                '<span class="nt">"p"</span><span class="p">:</span><span class="w"> </span>'
                '<span class="p">[</span><span class="mi">1</span><span class="p">,</span>'
                '<span class="w"> </span><span class="mf">-2.5e6</span><span class="p">,</span>'
                '<span class="w"> </span><span class="kc">null</span><span class="p">]</span>\n'
                '<span class="p">}</span>\n</code></pre></div>'
            )
            row = update(
                WEB,
                content=(
                    "~~~udiff\ndiff --git a/file b/file\n--- a/file\n+++ b/file\n"
                    "@@ -1 +1 @@\n old\n-<old>\n+<new>&\n~~~"
                ),
            )
            assert row.rendered_content == (
                '<div class="codehilite" data-code-language="Diff"><pre><span></span><code>'
                '<span class="gh">diff --git a/file b/file</span>\n'
                '<span class="gd">--- a/file</span>\n<span class="gi">+++ b/file</span>\n'
                '<span class="gu">@@ -1 +1 @@</span>\n<span class="w"> </span>old\n'
                '<span class="gd">-&lt;old&gt;</span>\n'
                '<span class="gi">+&lt;new&gt;&amp;</span>\n</code></pre></div>'
            )
            from zerver.lib.camo import get_camo_url

            href = "https://assets.fixture.invalid/image.JPEG?x=1&y=2"
            escaped_href = href.replace("&", "&amp;")
            row = update(API, content=f"[R&D]({href})")
            assert row.rendered_content.startswith(f'<p><a href="{escaped_href}">R&amp;D</a></p>')
            if settings.INLINE_IMAGE_PREVIEW and realm.inline_image_preview:
                thumbnail = get_camo_url(href).replace("&", "&amp;")
                assert row.rendered_content.endswith(
                    f'<div class="message_inline_image"><a href="{escaped_href}" title="R&amp;D">'
                    f'<img src="{thumbnail}"></a></div>'
                )
            row = update(WEB, content=f"> [R&D]({href})")
            assert row.rendered_content == (
                f'<blockquote>\n<p><a href="{escaped_href}">R&amp;D</a></p>\n</blockquote>'
            )
            realm.can_mention_many_users_group_id = groups["hamletcharacters"]
            realm.save(update_fields=["can_mention_many_users_group"])
            row = update(WEB, content=both)
            assert "topic-mention" in row.rendered_content
            public_url = f"/#narrow/channel/{public.id}-Denmark"
            anchor = topic.replace(" ", ".20")
            row = update(API, content=f"#**Denmark** #**Denmark>{topic}** #**Denmark>@۰۰۷**")
            assert row.rendered_content == (
                f'<p><a class="stream" data-stream-id="{public.id}" href="{public_url}">#Denmark</a> '
                f'<a class="stream-topic" data-stream-id="{public.id}" '
                f'href="{public_url}/topic/{anchor}/with/{msg.id}">#Denmark &gt; {topic}</a> '
                f'<a class="message-link" href="{public_url}/topic//near/۰۰۷">'
                "#Denmark &gt; <em>general chat</em> @ 💬</a></p>"
            )
            # The private channel has a matching message but no receipt
            # for the sender. Linking it must not reveal that message ID.
            assert private.recipient is not None
            protected = Message.objects.create(
                realm=realm,
                sender=users[0],
                recipient=private.recipient,
                sending_client=msg.sending_client,
                subject=topic.upper(),
                content="Private topic",
                date_sent=now(),
                is_channel_message=True,
            )
            original_history = private.history_public_to_subscribers
            try:
                private.history_public_to_subscribers = False
                private.save(update_fields=["history_public_to_subscribers"])
                raw_link = f"#**core team>{topic}**"
                private_url = f"/#narrow/channel/{private.id}-core-team/topic/{anchor}"
                row = update(WEB, content=raw_link)
                assert f'href="{private_url}"' in row.rendered_content
                # Resolve matching topics in both channels together. Names
                # in code can be candidates but must not become links.
                literal = " ".join(f"#**unavailable-{i}**" for i in range(65))
                extra = " ".join(f"#**Denmark>missing-{i}**" for i in range(17))
                mixed = f"`{literal}` {extra} #**Denmark>{topic}** {raw_link} #**Denmark>{topic.upper()}**"
                row = update(API, content=mixed)
                assert f"<code>{literal}</code>" in row.rendered_content
                assert row.rendered_content.count('class="stream-topic"') == 20
                assert row.rendered_content.count(f'/with/{msg.id}"') == 2
                assert row.rendered_content.count("/with/") == 2
                assert f'href="{private_url}"' in row.rendered_content
                before_receipt = row.rendered_content
                UserMessage.objects.create(user_profile=owner.user, message=protected)
                row = update(WEB, content=mixed)
                assert row.rendered_content == before_receipt.replace(
                    f'href="{private_url}"', f'href="{private_url}/with/{protected.id}"'
                )
                row = update(API, content=f"See {raw_link}")
                assert f'href="{private_url}/with/{protected.id}"' in row.rendered_content
            finally:
                private.history_public_to_subscribers = original_history
                private.save(update_fields=["history_public_to_subscribers"])
        finally:
            realm.can_mention_many_users_group_id = previous
            realm.save(update_fields=["can_mention_many_users_group"])
            UserProfile.objects.filter(id__in=[user.id for user in users]).delete()

    try:
        original = (public.can_send_message_group_id, public.can_create_topic_group_id)
        original_policy = public.topics_policy
        assert not public.deactivated
        groups = dict(
            NamedUserGroup.objects.filter(realm_for_sharding=public.realm).values_list("name", "id")
        )
        try:
            public.topics_policy = StreamTopicsPolicyEnum.disable_empty_topic.value
            public.save(update_fields=["topics_policy"])
            denied(
                "Sending messages to the general chat is not allowed in this channel.",
                topic="(no topic)",
                path=WEB,
            )
            public.topics_policy = StreamTopicsPolicyEnum.empty_topic_only.value
            public.save(update_fields=["topics_policy"])
            denied("Only the general chat topic is allowed in this channel.")
            row = update(
                API,
                topic="(no topic)",
                content="#**Denmark>no topic** #**Denmark>old@17** #**denmark**",
            )
            assert row.rendered_content == (
                "<p>#<strong>Denmark&gt;no topic</strong> #<strong>Denmark&gt;old@17</strong> "
                "#<strong>denmark</strong></p>"
            )
            public.deactivated = True
            public.save(update_fields=["deactivated"])
            denied("Not authorized to send to channel 'Denmark'", path=WEB)
            public.deactivated = False
            public.save(update_fields=["deactivated"])
            # Posting and topic creation errors both precede topic policy.
            public.can_send_message_group_id = groups[SystemGroups.NOBODY]
            public.save(update_fields=["can_send_message_group"])
            denied("You do not have permission to post in this channel.")
            public.can_send_message_group_id = groups["hamletcharacters"]
            public.can_create_topic_group_id = groups[SystemGroups.NOBODY]
            public.save(update_fields=["can_send_message_group", "can_create_topic_group"])
            denied("You do not have permission to create new topics in this channel.")
        finally:
            public.can_send_message_group_id, public.can_create_topic_group_id = original
            public.topics_policy = original_policy
            public.deactivated = False
            public.save(
                update_fields=[
                    "can_send_message_group",
                    "can_create_topic_group",
                    "topics_policy",
                    "deactivated",
                ]
            )
        for path in (API, WEB):
            for topic, code in (("Missing", "STREAM_DOES_NOT_EXIST"), ("آب\x07", "BAD_REQUEST")):
                before = list(ScheduledMessage.objects.filter(sender=owner.user).values())
                reply = request(
                    proxy,
                    owner,
                    "POST",
                    path,
                    upstream,
                    body=urlencode(
                        {
                            "type": "channel",
                            "to": 0,
                            "topic": topic,
                            "content": "Denied",
                            "scheduled_delivery_timestamp": when,
                        }
                    ),
                    status=400,
                )
                payload = json.loads(reply[1])
                assert payload["code"] == code
                if code == "STREAM_DOES_NOT_EXIST":
                    assert payload["stream_id"] == 0
                else:
                    assert payload["msg"] == "Invalid character in topic, at position 3!"
                assert list(ScheduledMessage.objects.filter(sender=owner.user).values()) == before
                events.assert_empty()
                responses.append(reply)
        wildcard_edits(groups)
        group_mentions(groups)
        rule = RealmFilter.objects.create(
            realm=owner.user.realm,
            pattern="#Bug(?P<id>[0-9]+)",
            url_template="https://example.com/issue/{id}",
            order=79,
        )
        try:
            row = update(API, content="## #Bug001\n\nSee #Bug124 and `#Bug25`")
            assert row.rendered_content == (
                '<h2><a href="https://example.com/issue/001">#Bug001</a></h2>\n'
                '<p>See <a href="https://example.com/issue/124">#Bug124</a> and <code>#Bug25</code></p>'
            )
            rule.url_template = "https://example.com/new/{id}"
            rule.save(update_fields=["url_template"])
            # A recipient edit validates the original text again but
            # only a content edit persists the new rendering.
            row = update(WEB, to=public.id)
            assert row.rendered_content.count("https://example.com/issue/") == 2
            row = update(API, content=row.content)
            assert row.rendered_content.count("https://example.com/new/") == 2
            row = update(
                WEB,
                content="2026-03-14 @team شماره #۱۲\nstatus_ok = 80% + 10% / {n} | 2^3\n#Bug42x",
            )
            assert row.rendered_content == (
                "<p>2026-03-14 @team شماره #۱۲<br>\n"
                "status_ok = 80% + 10% / {n} | 2^3<br>\n#Bug42x</p>"
            )
        finally:
            rule.delete()
        attachment = Attachment.objects.create(
            realm=owner.user.realm,
            owner=owner.user,
            file_name="doc.pdf",
            size=9,
            path_id=f"{owner.user.realm_id}/synthetic/{id}/doc.pdf",
            is_realm_public=False,
        )
        try:
            row = update(API, content=f"[report](/user_uploads/{attachment.path_id})")
            attachment.refresh_from_db()
            assert row.has_attachment and row.attachment_set.get() == attachment
            assert attachment.is_realm_public is False
            row = update(API, content=f"```quote\n[doc](/user_uploads/{attachment.path_id})\n```")
            assert row.has_attachment and row.attachment_set.get() == attachment
            assert row.rendered_content == (
                f'<blockquote>\n<p><a href="/user_uploads/{attachment.path_id}">doc</a></p>\n</blockquote>'
            )
            # Use a misleading extension. Only the stored MIME type
            # determines whether an explicit upload can play audio.
            attachment.content_type = "Audio/MPEG; charset=UTF-8"
            attachment.save(update_fields=["content_type"])
            src = f"/user_uploads/{attachment.path_id}"
            row = update(WEB, content=f"![صدا]({src}) ![]({src})")
            assert row.rendered_content == (
                f'<p><audio controls preload="metadata" src="{src}" title="صدا"></audio> '
                f'<audio controls preload="metadata" src="{src}"></audio></p>'
            )
            assert row.has_attachment and row.attachment_set.get() == attachment
            video = Attachment.objects.create(
                realm=owner.user.realm,
                owner=owner.user,
                file_name="clip.mp4",
                path_id=f"{owner.user.realm_id}/synthetic/{id}/clip.mp4",
                size=13,
                content_type="video/mp4",
                is_realm_public=False,
            )
            try:
                src = f"/user_uploads/{video.path_id}"
                row = update(API, content=f"[Video]({src}) [Again]({src})")
                assert row.rendered_content == (
                    f'<p><a href="{src}">Video</a> <a href="{src}">Again</a></p>\n'
                    '<div class="message_inline_image message_inline_video">'
                    f'<a href="{src}" title="Video"><video preload="metadata" src="{src}"></video></a></div>'
                )
                assert row.has_attachment and row.attachment_set.get() == video
                audio = f"/user_uploads/{attachment.path_id}"
                raw = f"![Clip]({src}) ![]({audio}?t=2&dl=1)"
                row = update(WEB, content=raw)
                assert row.rendered_content == f"<p>{raw.replace('&', '&amp;')}</p>"
                assert set(row.attachment_set.all()) == {video, attachment} and row.has_attachment
                row = update(WEB, content=f"> [Video]({src})")
                assert "<video " not in row.rendered_content
                assert row.attachment_set.get() == video
                row = update(API, content=f"[Download]({src}?dl=1) [Start]({src}#t=4)")
                assert row.rendered_content == (
                    f'<p><a href="{src}?dl=1">Download</a> <a href="{src}#t=4">Start</a></p>'
                )
                assert row.has_attachment and row.attachment_set.get() == video
                original_url = f"/user_uploads/{attachment.path_id}"
                row = update(WEB, content=f"[Movie]({original_url}?dl=1&name=clip.mp4)")
                escaped = f"{original_url}?dl=1&amp;name=clip.mp4"
                assert row.rendered_content == (
                    f'<p><a href="{escaped}">Movie</a></p>\n'
                    '<div class="message_inline_image message_inline_video">'
                    f'<a href="{escaped}" title="Movie"><video preload="metadata" src="{escaped}"></video></a></div>'
                )
                assert row.has_attachment and row.attachment_set.get() == attachment
            finally:
                video.delete()
            files = [
                Attachment.objects.create(
                    realm=owner.user.realm,
                    owner=owner.user,
                    file_name=name,
                    path_id=f"{owner.user.realm_id}/synthetic/{id}/{name}",
                    size=7,
                    content_type="application/octet-stream",
                    is_realm_public=False,
                )
                for name in ("README", "archive.bin", "movie.MPG4.gz", "...mp4")
            ]
            try:
                row = update(
                    API, content=" ".join(f"[File](/user_uploads/{file.path_id})" for file in files)
                )
                assert row.has_attachment
                assert set(row.attachment_set.all()) == set(files)
                assert row.rendered_content.count("<video ") == 1
                assert (
                    f'<video preload="metadata" src="/user_uploads/{files[2].path_id}">'
                    in row.rendered_content
                )
            finally:
                for file in files:
                    file.delete()
            row = update(WEB, content="No document")
            assert not row.has_attachment and not row.attachment_set.exists()
        finally:
            attachment.delete()
        row = update(WEB, subject=" (no topic) ")
        assert row.topic_name() == "(no topic)"
        row = update(API, topic="آ" * 61, content="Another message")
        assert row.topic_name() == "آ" * 57 + "..." and row.content == "Another message"
        invalid = request(
            proxy,
            owner,
            "PATCH",
            f"{WEB}/{id}",
            upstream,
            body=urlencode({"topic": "bad\x07topic"}),
            status=400,
        )
        assert json.loads(invalid[1])["msg"] == "Invalid character in topic, at position 4!"
        events.assert_empty()
        responses.append(invalid)
        localized = replace(
            owner,
            basic={**owner.basic, "Accept-Language": "fa"},
            web={**owner.web, "Accept-Language": "fa"},
        )
        for path in (API, WEB):
            invalid = request(
                proxy,
                localized,
                "PATCH",
                f"{path}/{id}",
                upstream,
                body=urlencode({"topic": "سلام\x07"}),
                status=400,
            )
            reason = json.loads(invalid[1])["msg"]
            assert "5" in reason and not reason.isascii(), reason
            responses.append(invalid)
            for fields in ["type=unknown", "topic=x&subject=y", "to=bad", "to=[null]"]:
                replies_localized = request(
                    proxy, localized, "PATCH", f"{path}/{id}", upstream, body=fields, status=400
                )
                responses.append(replies_localized)
        events.assert_empty()
        row = update(
            WEB,
            type="stream",
            to=private.id,
            topic="Private",
            scheduled_delivery_timestamp=when + 60,
        )
        assert row.stream_id == private.id and row.recipient_id == private.recipient_id
        assert row.topic_name() == "Private" and row.scheduled_timestamp.timestamp() == when + 60
        row = update(API, type="direct", to=json.dumps([peer.id]))
        assert row.stream_id is None and row.topic_name() == Message.DM_TOPIC
        assert row.to_dict()["to"] == [peer.id]
        row = update(WEB, topic="Ignored")
        assert row.topic_name() == Message.DM_TOPIC
        row = update(API, type="channel", to=public.id, topic="Back", content="Moved")
        assert row.stream_id == public.id and row.recipient_id == public.recipient_id
        assert row.topic_name() == "Back" and row.content == "Moved"
    finally:
        cancel(proxy, owner, events, id)
    return responses


def attachment_access(
    proxy: PrivateReadProxy,
    owner: Actor,
    peer: Actor,
    events: Events,
    when: int,
    upstream: str,
) -> list[ReadResult]:
    from django.utils.timezone import now

    from zerver.models import (
        Attachment,
        Client,
        Message,
        NamedUserGroup,
        ScheduledMessage,
        Stream,
        Subscription,
        UserMessage,
    )

    realm = owner.user.realm
    private = Stream.objects.get(
        realm=realm, name="core team", invite_only=True, history_public_to_subscribers=True
    )
    public = Stream.objects.get(realm=realm, name="Denmark", invite_only=False)
    assert private.recipient and public.recipient
    subscription = Subscription.objects.get(
        user_profile=owner.user, recipient=private.recipient, active=True
    )
    stream = Stream.objects.filter(id=private.id)
    subscriptions = Subscription.objects.filter(id=subscription.id)
    original = private.can_add_subscribers_group_id
    group = NamedUserGroup.objects.get(realm_for_sharding=realm, name="hamletcharacters")
    file = Attachment.objects.create(
        realm=realm,
        owner=peer.user,
        file_name="گزارش.csv",
        size=13,
        path_id=f"{realm.id}/synthetic/{secrets.token_hex(6)}/گزارش.csv",
        is_realm_public=None,
        is_web_public=False,
    )
    path = f"user_uploads/{file.path_id}?download=1&version=2"
    link = f"[گزارش]({realm.url}/{path})"
    other_scheme = "https" if realm.url.startswith("http:") else "http"
    other_url = f"{other_scheme}://{realm.host}/{path}"
    message = Message.objects.create(
        realm=realm,
        sender=peer.user,
        recipient=private.recipient,
        sending_client=Client.objects.get(name="website"),
        subject="Synthetic file",
        content=link,
        date_sent=now(),
        is_channel_message=True,
    )
    responses: list[ReadResult] = []
    fallback = (
        upstream if upstream == proxy.django_address else f"{upstream} : {proxy.django_address}"
    )

    job_id: int

    def check(
        content: str,
        href: str | None,
        *,
        claimed: bool,
        public_file: bool = False,
        add: bool = False,
    ) -> None:
        row = ScheduledMessage.objects.get(id=job_id, sender=owner.user)
        assert row.content == content and row.has_attachment == claimed
        assert list(row.attachment_set.all()) == ([file] if claimed else [])
        if href:
            href = href.replace("&", "&amp;")
            assert row.rendered_content == f'<p><a href="{href}">گزارش</a></p>', (
                row.rendered_content
            )
        file.refresh_from_db()
        assert file.is_realm_public is public_file and file.is_web_public is False
        if add:
            announce(events, {"op": "add", "scheduled_messages": [row.to_dict()]})
        else:
            announce(events, {"op": "update", "scheduled_message": row.to_dict()})

    def edit(
        url: str | None, *, claimed: bool, public_file: bool = False, foreign: bool = False
    ) -> None:
        content = f"[گزارش]({url})" if url else "Removed"
        response = request(
            proxy,
            owner,
            "PATCH",
            f"{WEB}/{job_id}",
            fallback if foreign else upstream,
            body=urlencode({"content": content}),
        )
        assert json.loads(response[1]) == OK
        responses.append(response)
        check(content, url, claimed=claimed, public_file=public_file)

    try:
        file.messages.add(message)
        result = request(
            proxy,
            owner,
            "POST",
            API,
            upstream,
            body=urlencode(
                {
                    "type": "direct",
                    "to": json.dumps([peer.id]),
                    "content": link,
                    "scheduled_delivery_timestamp": when,
                }
            ),
        )
        job_id = json.loads(result[1])["scheduled_message_id"]
        try:
            check(link, path, claimed=True, add=True)
            # Retain an existing link even when a fresh claim would fail.
            stream.update(history_public_to_subscribers=False)
            edit(other_url, claimed=True)
            edit(None, claimed=False)
            edit(other_url, claimed=False)
            UserMessage.objects.create(user_profile=owner.user, message=message)
            # Mix a receipt-backed claim, owned files, a cached public
            # file, a private file and a missing path in one edit.
            stem = f"{realm.id}/synthetic/{secrets.token_hex(6)}"
            files = Attachment.objects.bulk_create(
                [
                    Attachment(
                        realm=realm,
                        owner=owner.user if index < 20 else peer.user,
                        file_name=f"{index}.txt",
                        size=6,
                        path_id=f"{stem}/{index}.txt",
                        is_realm_public=True if index == 20 else None,
                    )
                    for index in range(22)
                ]
            )
            try:
                paths = [item.path_id for item in files] + [
                    file.path_id,
                    file.path_id,
                    f"{stem}/missing.txt",
                ]
                content = " ".join(f"[text](/user_uploads/{path_id})" for path_id in paths)
                reply = request(
                    proxy,
                    owner,
                    "PATCH",
                    f"{API}/{job_id}",
                    upstream,
                    body=urlencode({"content": content}),
                )
                assert json.loads(reply[1]) == OK
                responses.append(reply)
                row = ScheduledMessage.objects.get(id=job_id, sender=owner.user)
                assert row.has_attachment and set(row.attachment_set.all()) == {*files[:21], file}
                assert row.rendered_content.count("<a ") == len(paths)
                assert not Attachment.objects.filter(
                    id__in=[item.id for item in files], is_realm_public=None
                ).exists()
                announce(events, {"op": "update", "scheduled_message": row.to_dict()})
                edit(None, claimed=False)
            finally:
                Attachment.objects.filter(id__in=[item.id for item in files]).delete()
            edit(f"/{path}", claimed=True)
            edit(None, claimed=False)
            subscriptions.update(active=False)
            edit(other_url, claimed=False)
            stream.update(can_add_subscribers_group=group)
            edit(other_url, claimed=True)
            for origin in (f"{realm.url}.invalid", f"{realm.url}:65534"):
                edit(f"{origin}/{path}", claimed=False, foreign=True)
            stream.update(can_add_subscribers_group_id=original)
            Message.objects.filter(id=message.id).update(recipient=public.recipient)
            Attachment.objects.filter(id=file.id).update(is_realm_public=None)
            edit(other_url, claimed=True, public_file=True)
        finally:
            cancel(proxy, owner, events, job_id)
    finally:
        subscriptions.update(active=True)
        stream.update(history_public_to_subscribers=True, can_add_subscribers_group_id=original)
        file.delete()
        message.delete()
    return responses


def pending_thumbnail_edits(
    proxy: PrivateReadProxy, owner: Actor, peer: Actor, events: Events, when: int, upstream: str
) -> list[ReadResult]:
    from zerver.models import Attachment, ImageAttachment, ScheduledMessage

    realm = owner.user.realm
    path = f"{realm.id}/synthetic/{secrets.token_hex(6)}/example.png"
    url = f"/user_uploads/{path}"
    link = f"[عکس]({url})"
    channel = events.channel
    assert channel.queue_declare(queue="thumbnail", durable=True).method.message_count == 0
    file = Attachment.objects.create(
        realm=realm,
        owner=owner.user,
        path_id=path,
        is_realm_public=False,
        file_name="example.png",
        size=5,
    )
    image = ImageAttachment.objects.create(
        realm=realm,
        path_id=path,
        content_type="image/png",
        original_width_px=240,
        original_height_px=120,
        frames=1,
    )

    def thumbnail() -> bool:
        return take_thumbnail(events, image.id, path)

    try:
        created = request(
            proxy,
            owner,
            "POST",
            API,
            upstream,
            body=urlencode(
                {
                    "type": "direct",
                    "to": json.dumps([peer.id]),
                    "content": link,
                    "scheduled_delivery_timestamp": when,
                }
            ),
        )
        job_id = json.loads(created[1])["scheduled_message_id"]
        try:
            job = ScheduledMessage.objects.get(id=job_id, sender=owner.user)
            assert job.has_attachment and job.attachment_set.get() == file
            expected = f'<p><a href="{url}">عکس</a></p>'
            if settings.INLINE_IMAGE_PREVIEW and realm.inline_image_preview:
                expected += (
                    f'\n<div class="message_inline_image"><a href="{url}" title="عکس">'
                    '<img class="image-loading-placeholder" data-original-content-type="image/png" '
                    'data-original-dimensions="240x120" src="/static/images/loading/loader-black.svg"></a></div>'
                )
            assert job.rendered_content == expected
            wait_until(thumbnail)
            assert not thumbnail()
            announce(events, {"op": "add", "scheduled_messages": [job.to_dict()]})
            rejected = request(
                proxy,
                owner,
                "PATCH",
                f"{API}/{job_id}",
                upstream,
                body=urlencode({"content": link, "scheduled_delivery_timestamp": 1}),
                status=400,
            )
            events.assert_empty()
            assert not thumbnail()
            # Preview discovery scans the source. Code suppresses the claim,
            # and repeated references still enqueue just one job per image.
            code = f"`{link}` `{link}`"
            edited = request(
                proxy,
                owner,
                "PATCH",
                f"{WEB}/{job_id}",
                upstream,
                body=urlencode({"content": code}),
            )
            job = ScheduledMessage.objects.get(id=job_id, sender=owner.user)
            assert job.content == code and not job.has_attachment
            assert not job.attachment_set.exists()
            assert job.rendered_content == f"<p><code>{link}</code> <code>{link}</code></p>"
            wait_until(thumbnail)
            assert not thumbnail()
            announce(events, {"op": "update", "scheduled_message": job.to_dict()})
            replies = [rejected, edited]

            # The display limit must not truncate thumbnail jobs or
            # attachment claims. Reverse the links to separate display
            # order from queue order and reference one image twice.
            paths = [f"{path.rsplit('/', 1)[0]}/{i}.png" for i in range(25)]
            images = ImageAttachment.objects.bulk_create(
                [
                    ImageAttachment(
                        realm=realm,
                        path_id=key,
                        content_type="image/png",
                        original_width_px=240,
                        original_height_px=120,
                        frames=1,
                    )
                    for key in paths
                ]
            )
            try:
                Attachment.objects.bulk_create(
                    [
                        Attachment(
                            realm=realm,
                            owner=owner.user,
                            path_id=key,
                            is_realm_public=False,
                            file_name=key.rsplit("/", 1)[1],
                            size=5,
                        )
                        for key in paths
                    ]
                )
                for count, route, reply in [(25, API, False), (24, WEB, False), (24, API, True)]:
                    urls = [f"/user_uploads/{key}" for key in reversed(paths[:count])]
                    links = [*urls, urls[0]]
                    content = " ".join(f"[عکس]({item})" for item in links)
                    if reply:
                        content += ' [علی | Back&#33;](#narrow/dm/1/near/3 "zulip-message-reply")'
                    replies.append(
                        request(
                            proxy,
                            owner,
                            "PATCH",
                            f"{route}/{job_id}",
                            upstream,
                            body=urlencode({"content": content}),
                        )
                    )
                    saved = ScheduledMessage.objects.get(id=job_id, sender=owner.user)
                    assert saved.has_attachment and set(
                        saved.attachment_set.values_list("path_id", flat=True)
                    ) == set(paths[:count])
                    html = "<p>" + " ".join(f'<a href="{item}">عکس</a>' for item in links) + "</p>"
                    if reply:
                        html = html.removesuffix("</p>") + (
                            ' <a class="message-reply-link" href="#narrow/dm/1/near/3">'
                            '<strong class="message-reply-sender" dir="auto">علی</strong>'
                            '<span class="message-reply-excerpt" dir="auto">Back&#33;</span></a></p>'
                        )
                    elif (
                        count == 24 and settings.INLINE_IMAGE_PREVIEW and realm.inline_image_preview
                    ):
                        preview_html = expected.split("\n", 1)[1]
                        html += "\n" + "".join(preview_html.replace(url, item) for item in urls)
                    assert saved.rendered_content == html
                    for pending_image in images[:count]:
                        wait_until(
                            partial(take_thumbnail, events, pending_image.id, pending_image.path_id)
                        )
                    assert not thumbnail()
                    announce(events, {"op": "update", "scheduled_message": saved.to_dict()})
            finally:
                ImageAttachment.objects.filter(realm=realm, path_id__in=paths).delete()
                Attachment.objects.filter(realm=realm, path_id__in=paths).delete()

            def preview(route: str, content: str, html: str, *, pending: bool = False) -> None:
                replies.append(
                    request(
                        proxy,
                        owner,
                        "PATCH",
                        f"{route}/{job_id}",
                        upstream,
                        body=urlencode({"content": content}),
                    )
                )
                saved = ScheduledMessage.objects.get(id=job_id, sender=owner.user)
                assert saved.has_attachment and saved.attachment_set.get() == file
                assert saved.content == content and saved.rendered_content == html, (
                    saved.rendered_content
                )
                if pending:
                    wait_until(thumbnail)
                announce(events, {"op": "update", "scheduled_message": saved.to_dict()})
                assert not thumbnail()

            preview(
                API,
                f"!{link}",
                '<p><img alt="عکس" class="inline-image image-loading-placeholder" '
                'data-original-content-type="image/png" data-original-dimensions="240x120" '
                f'data-original-src="{url}" src="/static/images/loading/loader-black.svg"></p>',
                pending=True,
            )
            anchor = f'<a href="{url}">عکس</a>'
            pending_preview = expected.removeprefix(f"<p>{anchor}</p>")
            preview(
                WEB,
                f"# {link}\n\nNext",
                f"<h1>{anchor}</h1>\n<p>Next</p>{pending_preview}",
                pending=True,
            )
            image.frames = 2
            image.content_type = "image/gif"
            image.thumbnail_metadata = [
                {
                    "extension": "webp",
                    "max_width": width,
                    "max_height": height,
                    "animated": animated,
                    "content_type": "image/webp",
                    "width": width,
                    "height": height,
                    "byte_size": 80,
                }
                for width, height, animated in [
                    (840, 560, True),
                    (1024, 768, False),
                    (840, 560, False),
                ]
            ]
            image.save(update_fields=["frames", "content_type", "thumbnail_metadata"])
            animated = f'<p><a href="{url}">عکس</a></p>'
            if settings.INLINE_IMAGE_PREVIEW and realm.inline_image_preview:
                animated += (
                    f'\n<div class="message_inline_image"><a href="{url}" title="عکس">'
                    '<img data-animated="true" data-original-content-type="image/gif" '
                    'data-original-dimensions="240x120" '
                    f'src="/user_uploads/thumbnail/{path}/840x560-anim.webp"></a></div>'
                )
            preview(WEB, link, animated)
            auto = animated.removeprefix(f"<p>{anchor}</p>")
            preview(
                API,
                f"- {link}\n  - {link}",
                f"<ul>\n<li>{anchor}<ul>\n<li>{anchor}</li>\n</ul>\n{auto.lstrip()}</li>\n</ul>",
            )
            preview(
                WEB,
                f"|Name|File|\n|---|---|\n|Here|{link}|\n\nEnd",
                "<table>\n<thead>\n<tr>\n<th>Name</th>\n<th>File</th>\n</tr>\n</thead>\n"
                f"<tbody>\n<tr>\n<td>Here</td>\n<td>{anchor}</td>\n</tr>\n</tbody>\n"
                f"</table>\n<p>End</p>{auto}",
            )
            inline = (
                '<img alt="عکس" class="inline-image" data-animated="true" '
                'data-original-content-type="image/gif" data-original-dimensions="240x120" '
                f'data-original-src="{url}" src="/user_uploads/thumbnail/{path}/840x560-anim.webp">'
            )
            # A quoted link claims the file but does not generate a preview.
            # The first unquoted link adds one preview after its paragraph.
            extra = auto or "\n"
            preview(
                API,
                f"> {link}\n\nSee {link} {link} !{link}\n\nNext !{link}",
                f"<blockquote>\n<p>{anchor}</p>\n</blockquote>\n"
                f"<p>See {anchor} {anchor} {inline}</p>{extra}<p>Next {inline}</p>",
            )
            image.frames = 1
            image.content_type = "image/tiff"
            image.save(update_fields=["frames", "content_type"])
            preview(
                API,
                f"!{link}",
                '<p><img alt="عکس" class="inline-image" data-original-content-type="image/tiff" '
                f'data-original-dimensions="240x120" data-original-src="{url}" '
                'data-transcoded-image="1024x768.webp" '
                f'src="/user_uploads/thumbnail/{path}/840x560.webp"></p>',
            )
            return replies
        finally:
            cancel(proxy, owner, events, job_id)
    finally:
        image.delete()
        file.delete()


MEMCACHED_BACKEND = "zerver.lib.singleton_bmemcached.SingletonBMemcached"


def alert_upstream(proxy: PrivateReadProxy, upstream: str) -> str:
    if (
        upstream == proxy.django_address
        or settings.CACHES["default"]["BACKEND"] == MEMCACHED_BACKEND
    ):
        return upstream
    return f"{upstream} : {proxy.django_address}"


@contextmanager
def shared_cache(directory: Path, binary: Path | None) -> Iterator[None]:
    if binary is None:
        backend = {
            "BACKEND": "django.core.cache.backends.filebased.FileBasedCache",
            "LOCATION": str(directory / "cache"),
        }
        with override_settings(CACHES={**settings.CACHES, "default": backend}):
            yield
        return

    port = reserve_port()
    cache = {"BACKEND": MEMCACHED_BACKEND, "LOCATION": f"127.0.0.1:{port}", "OPTIONS": {}}
    with (
        process(
            [str(binary), "-l", "127.0.0.1", "-p", str(port), "-U", "0"],
            directory / "memcached.log",
        ) as server,
        override_settings(CACHES={**settings.CACHES, "default": cache}),
    ):

        def ready() -> bool:
            assert server.poll() is None
            with socket.create_connection(("127.0.0.1", port), timeout=1) as sock:
                sock.sendall(b"version\r\n")
                return sock.recv(128).startswith(b"VERSION ")

        wait_until(ready)
        yield


def listener_settings(
    directory: Path,
    broker: PrivateActivity,
    owner: Actor,
    direct_writes: bool,
    channel_writes: bool,
) -> dict[str, str]:
    from check_onboarding_write import preview_environment
    from django.core.cache import cache

    from zerver.lib.cache import KEY_PREFIX
    from zerver.lib.emoji import emoji_codes_path
    from zerver.lib.upload import get_public_upload_root_url

    secret = directory / "synthetic-secret"
    secret.write_text(settings.SECRET_KEY)
    secret.chmod(0o600)
    alerts = {}
    if channel_writes and settings.CACHES["default"]["BACKEND"] == MEMCACHED_BACKEND:
        prefix = cache.make_key(KEY_PREFIX)
        alerts["ZULIP_RUST_SCHEDULED_BOT_ALERTS"] = json.dumps(
            {
                "notification_bot": settings.NOTIFICATION_BOT,
                "offline_threshold_secs": settings.OFFLINE_THRESHOLD_SECS,
                "cache_prefix": prefix,
                "key_prefixes": [prefix],
                "address": settings.CACHES["default"]["LOCATION"],
            }
        )
    return {
        **alerts,
        "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(secret),
        "ZULIP_RUST_DJANGO_AUTH_BACKENDS": json.dumps(settings.AUTHENTICATION_BACKENDS),
        "ZULIP_RUST_SESSION_COOKIE_NAME": settings.SESSION_COOKIE_NAME,
        "ZULIP_RUST_CSRF_COOKIE_NAME": settings.CSRF_COOKIE_NAME,
        "ZULIP_RUST_CLIENT_IP_SOURCE": "proxy",
        "ZULIP_RUST_WEB_POST_SCHEME": "https",
        **rust_activity_environment(broker),
        "ZULIP_RUST_SCHEDULED_MESSAGE_RESCHEDULES": "1",
        "ZULIP_RUST_SCHEDULED_DIRECT_WRITES": "1" if direct_writes else "0",
        "ZULIP_RUST_SCHEDULED_CHANNEL_WRITES": "1" if channel_writes else "0",
        **(
            {
                "ZULIP_RUST_SCHEDULED_EMOJI_CODES_FILE": str(emoji_codes_path),
                **preview_environment(directory),
                "ZULIP_RUST_CROSS_REALM_BOT_EMAILS": json.dumps(
                    sorted(settings.CROSS_REALM_BOT_EMAILS)
                ),
                "ZULIP_RUST_EMOJI_URL_BASE": get_public_upload_root_url(),
            }
            if direct_writes
            else {}
        ),
        "ZULIP_RUST_MAX_MESSAGE_LENGTH": str(settings.MAX_MESSAGE_LENGTH),
        "ZULIP_RUST_SCHEDULED_REALM_URLS": json.dumps({owner.user.realm_id: owner.user.realm.url}),
    }


def check_accounting(
    proxy: PrivateReadProxy,
    owner: Actor,
    peer: Actor,
    events: Events,
    activity: ActivityObserver,
    counter: QuotaCounter,
    listener: dict[str, str],
) -> None:
    from zerver.models import (
        Attachment,
        Client,
        NamedUserGroup,
        RealmFilter,
        ScheduledMessage,
        Stream,
        UserProfile,
    )
    from zerver.models.groups import SystemGroups
    from zerver.models.recipients import get_direct_message_group

    check_channels = listener["ZULIP_RUST_SCHEDULED_CHANNEL_WRITES"] == "1"
    bot = UserProfile.objects.get(
        realm=owner.user.realm, is_active=True, bot_type=UserProfile.DEFAULT_BOT
    )

    def phase(upstream: str) -> None:
        consecutive = 0

        def ready() -> bool:
            nonlocal consecutive
            # Unauthenticated probes do not consume the owner's quota.
            response, observed = proxy.observe("GET", owner.host, {}, API)
            consecutive = consecutive + 1 if response[0] == 401 and observed == upstream else 0
            return consecutive >= 3

        wait_until(ready)

        def write(
            method: str,
            url: str,
            expected: str,
            query: str,
            *,
            status: int = 200,
            **fields: str | int,
        ) -> ReadResult:
            before = counter.sample()
            start = int(time())
            reply = request(
                proxy,
                owner,
                method,
                url + "?client=ZulipMigration",
                expected,
                body=urlencode(fields) if fields else None,
                status=status,
            )
            counter.record_allowed(before, reply, query, status=status)
            activity.expect(
                user_id=owner.id,
                client_id=Client.objects.get(name="ZulipMigration").id,
                query=query,
                since=start,
                label=f"{method} {url}",
            )
            return reply

        created = write(
            "POST",
            API,
            upstream,
            "create_scheduled_message_backend",
            type="direct",
            to=json.dumps([peer.id]),
            content=INITIAL,
            scheduled_delivery_timestamp=int(time()) + 86400,
            extra="unknown",
        )
        assert json.loads(created[1])["ignored_parameters_unsupported"] == ["extra"]
        id = json.loads(created[1])["scheduled_message_id"]
        row = ScheduledMessage.objects.get(id=id, sender=owner.user)
        announce(events, {"op": "add", "scheduled_messages": [row.to_dict()]})
        detail = f"{WEB}/{id}"
        update = "update_scheduled_message_backend"
        before = counter.sample()
        headers = {key: value for key, value in owner.web.items() if key != "X-CSRFToken"}
        forbidden, actual = proxy.observe(
            "PATCH",
            owner.host,
            {**headers, "Content-Type": "application/x-www-form-urlencoded"},
            detail,
            body="content=forbidden",
        )
        assert (forbidden[0], actual) == (403, upstream)
        # A malformed form must not bypass authentication or CSRF.
        for path, invalid_headers, expected_status in [(API, {}, 401), (WEB, headers, 403)]:
            response, actual = proxy.observe(
                "POST",
                owner.host,
                {**invalid_headers, "Content-Type": "application/x-www-form-urlencoded"},
                path,
                body="to=invalid",
            )
            assert (response[0], actual) == (expected_status, upstream)
        assert before.arrival == counter.sample().arrival
        events.assert_empty()
        activity.assert_empty()
        write(
            "POST",
            API,
            upstream,
            "create_scheduled_message_backend",
            status=400,
            content="Missing recipient",
        )
        write("PATCH", detail, upstream, update, status=400, to="[true]")
        events.assert_empty()
        write("PATCH", detail, upstream, update, status=400, type="private")
        write("PATCH", f"{API}/{id}", upstream, update, status=400, to="[]")
        write("PATCH", detail, upstream, update, status=400, content="\n ")
        _, outsider = foreign_users(owner)
        denied = write("PATCH", detail, upstream, update, status=400, to=json.dumps([outsider.id]))
        assert json.loads(denied[1])["msg"] == f"Invalid user ID {outsider.id}"
        events.assert_empty()
        with inactive_recipient(peer.user):
            reply = write("PATCH", detail, upstream, update, status=400, content="Inactive")
            assert json.loads(reply[1])["msg"] == f"'{peer.user.email}' is no longer using Zulip."
            events.assert_empty()
        write(
            "PATCH",
            f"{API}/{id}",
            upstream,
            update,
            status=400,
            to="[999999999,999999998]",
            content="\x00",
        )
        events.assert_empty()
        realm = owner.user.realm
        original = realm.direct_message_permission_group_id
        try:
            realm.direct_message_permission_group_id = NamedUserGroup.objects.get(
                realm_for_sharding=realm, name=SystemGroups.NOBODY
            ).id
            realm.save(update_fields=["direct_message_permission_group"])
            with fresh_dm_group(owner, peer) as members:
                write("PATCH", detail, upstream, update, status=400, to=json.dumps(members))
                assert get_direct_message_group(members) is None
                write(
                    "POST",
                    API,
                    upstream,
                    "create_scheduled_message_backend",
                    status=400,
                    to=json.dumps(members),
                    type="direct",
                    content=INITIAL,
                    scheduled_delivery_timestamp=int(time()) + 86400,
                )
                assert get_direct_message_group(members) is not None
                assert ScheduledMessage.objects.get(sender=owner.user).to_dict() == row.to_dict()
                events.assert_empty()
        finally:
            realm.direct_message_permission_group_id = original
            realm.save(update_fields=["direct_message_permission_group"])
        file = Attachment.objects.create(
            realm=owner.user.realm,
            owner=owner.user,
            file_name="quota.csv",
            size=5,
            path_id=f"{owner.user.realm_id}/synthetic/{id}/quota.csv",
            is_realm_public=None,
        )
        try:
            assert not owner.user.translate_emoticons
            link = f"### [file]({owner.user.realm.url}/user_uploads/{file.path_id})\n---\nQuota :rocket: :)\n\nA | B\n--|--\nx|y\n\n    :rocket:"
            link += "\n~~~text\n<file>\n~~~"
            reply = write("PATCH", detail, upstream, update, content=link, client="unused", extra=1)
            assert json.loads(reply[1]) == {**OK, "ignored_parameters_unsupported": ["extra"]}
            row.refresh_from_db()
            assert row.content == link and row.attachment_set.get() == file
            assert (
                row.rendered_content
                == f'<h3><a href="user_uploads/{file.path_id}">file</a></h3>\n<hr>\n<p>Quota '
                '<span aria-label="rocket" class="emoji emoji-1f680" role="img" title="rocket">:rocket:</span> :)</p>'
                "\n<table>\n<thead>\n<tr>\n<th>A</th>\n<th>B</th>\n</tr>\n</thead>\n"
                "<tbody>\n<tr>\n<td>x</td>\n<td>y</td>\n</tr>\n</tbody>\n</table>"
                '\n<div class="codehilite"><pre><span></span><code>:rocket:\n</code></pre></div>'
                '\n\n<div class="codehilite" data-code-language="Text only"><pre><span></span><code>&lt;file&gt;\n</code></pre></div>'
            )
            announce(events, {"op": "update", "scheduled_message": row.to_dict()})
            write("PATCH", detail, upstream, update, to=json.dumps([bot.id]))
            row.refresh_from_db()
            assert row.to_dict()["to"] == [bot.id] and row.content == link
            assert row.attachment_set.get() == file
            announce(events, {"op": "update", "scheduled_message": row.to_dict()})
        finally:
            file.delete()
        rule = RealmFilter.objects.create(
            realm=owner.user.realm,
            pattern="Ticket (?P<id>[0-9]+)",
            url_template="https://example.com/ticket/{id}",
        )
        try:
            write("PATCH", detail, upstream, update, content="Ticket 123 and `Ticket 456`")
            row.refresh_from_db()
            assert row.rendered_content == (
                '<p><a href="https://example.com/ticket/123">Ticket 123</a> and '
                "<code>Ticket 456</code></p>"
            )
            announce(events, {"op": "update", "scheduled_message": row.to_dict()})
        finally:
            rule.delete()
        write("DELETE", detail, proxy.django_address, "delete_scheduled_messages")
        announce(events, {"op": "remove", "scheduled_message_id": id})
        assert not ScheduledMessage.objects.filter(id=id).exists()
        if check_channels:
            stream = Stream.objects.get(realm=owner.user.realm, name="Denmark")
            created = write(
                "POST",
                WEB,
                upstream,
                "create_scheduled_message_backend",
                type="channel",
                to=stream.id,
                topic="Original",
                content=INITIAL,
                scheduled_delivery_timestamp=int(time()) + 86400,
            )
            id = json.loads(created[1])["scheduled_message_id"]
            row = ScheduledMessage.objects.get(id=id, sender=owner.user)
            assert row.stream_id == stream.id
            announce(events, {"op": "add", "scheduled_messages": [row.to_dict()]})
            write("PATCH", f"{API}/{id}", upstream, update, status=400, topic="bad\x07topic")
            events.assert_empty()
            write("PATCH", f"{API}/{id}", upstream, update, content=EDITED, topic="Changed")
            row.refresh_from_db()
            assert row.content == EDITED and row.topic_name() == "Changed"
            announce(events, {"op": "update", "scheduled_message": row.to_dict()})
            write("DELETE", f"{API}/{id}", proxy.django_address, "delete_scheduled_messages")
            announce(events, {"op": "remove", "scheduled_message_id": id})
            assert not ScheduledMessage.objects.filter(id=id).exists()
        activity.assert_empty()

    phase(proxy.django_address)
    with rust_http_service(listener) as port:
        proxy.enable_routes((ROUTE,), port, upstreams_per_route=2)
        phase(f"127.0.0.1:{port}")
    proxy.disable_route(ROUTE)
    phase(proxy.django_address)
    successes = 24 if check_channels else 15
    requests = successes + (33 if check_channels else 30)
    counter.verify_total(requests)
    assert events.count == successes
    assert activity.count == requests
    print(
        f"{requests} scheduled requests passed with one Redis charge and activity each, "
        f"and {successes} owner events for successful writes."
    )


def exercise(
    proxy: PrivateReadProxy,
    directory: Path,
    owner: Actor,
    peer: Actor,
    events: Events,
    broker: PrivateActivity,
    direct_writes: bool,
    channel_writes: bool,
) -> None:
    when = int(time()) + 86_400
    django_address = proxy.django_address

    def ready(upstream: str) -> None:
        consecutive = 0

        def current() -> bool:
            nonlocal consecutive
            for path, headers in ((API, owner.basic), (WEB, owner.web)):
                reply, route = proxy.observe("GET", owner.host, headers, path)
                if reply[0] != 200 or route != upstream:
                    consecutive = 0
                    return False
            consecutive += 1
            return consecutive >= 3

        wait_until(current, timeout=30)

    def direct_edits(upstream: str) -> list[ReadResult]:
        from zerver.lib.markdown import markdown_convert
        from zerver.lib.upload import get_emoji_url
        from zerver.models import Attachment, RealmEmoji, RealmFilter, ScheduledMessage
        from zerver.models.realm_emoji import get_name_keyed_dict_for_active_realm_emoji

        fallback = (
            django_address if upstream == django_address else f"{upstream} : {django_address}"
        )
        body = urlencode(
            {
                "type": "private",
                "to": json.dumps([owner.id, owner.id]),
                "content": "سلام **دنیا**.",
                "scheduled_delivery_timestamp": when,
            }
        )
        result = request(
            proxy,
            owner,
            "POST",
            WEB + "?z=1&extra=2",
            upstream,
            body=body + "&" + urlencode({"extra": "3", "a": "yes", "موضوع": "test"}),
        )
        id = json.loads(result[1])["scheduled_message_id"]
        assert json.loads(result[1]) == {
            **OK,
            "scheduled_message_id": id,
            "ignored_parameters_unsupported": ["a", "extra", "z", "موضوع"],
        }
        row = ScheduledMessage.objects.get(id=id, sender=owner.user)
        assert not row.read_by_sender
        assert row.rendered_content == "<p>سلام <strong>دنیا</strong>.</p>"
        assert row.to_dict()["to"] == [owner.id]
        announce(events, {"op": "add", "scheduled_messages": [row.to_dict()]})
        detail = f"{API}/{id}"
        invalid = invalid_inputs(proxy, owner, peer, events, when, upstream, id, channel=False)
        ignored = request(
            proxy,
            owner,
            "PATCH",
            detail,
            upstream,
            body="read_by_sender=invalid&extra=1",
            status=400,
        )
        assert json.loads(ignored[1]) == {
            "result": "error",
            "msg": "Nothing to change",
            "code": "BAD_REQUEST",
        }
        events.assert_empty()
        denied = request(proxy, peer, "PATCH", detail, upstream, body="content=denied", status=404)
        past = request(
            proxy,
            peer,
            "PATCH",
            detail,
            upstream,
            body="content=denied&scheduled_delivery_timestamp=1",
            status=400,
        )
        assert json.loads(past[1])["msg"] == "Scheduled delivery time must be in the future."
        ScheduledMessage.objects.filter(id=id).update(delivered=True)
        sent = request(
            proxy, owner, "PATCH", f"{WEB}/{id}", upstream, body="content=sent", status=400
        )
        assert json.loads(sent[1])["msg"] == "Scheduled message was already sent"
        ScheduledMessage.objects.filter(id=id).update(
            delivered=False, failed=True, failure_message="Synthetic failure"
        )
        failed = request(proxy, owner, "PATCH", detail, upstream, body="content=failed", status=400)
        assert json.loads(failed[1])["msg"] == "Scheduled delivery time must be in the future."
        row = ScheduledMessage.objects.get(id=id, sender=owner.user)
        assert row.content == "سلام **دنیا**." and row.failure_message == "Synthetic failure"
        events.assert_empty()
        move = request(
            proxy,
            owner,
            "PATCH",
            detail,
            upstream,
            body=urlencode(
                {
                    "type": "direct",
                    "to": json.dumps([peer.id, owner.id, peer.id]),
                    "scheduled_delivery_timestamp": when + 120,
                }
            ),
        )
        row = ScheduledMessage.objects.get(id=id, sender=owner.user)
        assert row.to_dict()["to"] == [peer.id]
        assert (
            not row.failed
            and row.failure_message is None
            and row.scheduled_timestamp.timestamp() == when + 120
        )
        assert row.content == "سلام **دنیا**." and not row.read_by_sender
        announce(events, {"op": "update", "scheduled_message": row.to_dict()})
        policies = check_dm_permissions(proxy, owner, peer, events, id, when, upstream)
        attachment = Attachment.objects.create(
            realm=owner.user.realm,
            owner=owner.user,
            path_id=f"{owner.user.realm_id}/synthetic/{id}/doc.txt",
            is_realm_public=None,
            file_name="doc.txt",
            size=8,
        )
        try:
            link = f"[doc.txt](/user_uploads/{attachment.path_id})"
            linked = request(
                proxy, owner, "PATCH", detail, upstream, body=urlencode({"content": link})
            )
            row = ScheduledMessage.objects.get(id=id, sender=owner.user)
            attachment.refresh_from_db()
            assert attachment.is_realm_public is False
            assert row.has_attachment and row.attachment_set.get() == attachment
            assert (
                row.rendered_content
                == f'<p><a href="/user_uploads/{attachment.path_id}">doc.txt</a></p>'
            )
            announce(events, {"op": "update", "scheduled_message": row.to_dict()})
            retained = request(
                proxy, owner, "PATCH", detail, upstream, body=urlencode({"content": link})
            )
            row = ScheduledMessage.objects.get(id=id, sender=owner.user)
            assert row.has_attachment and row.attachment_set.get() == attachment
            announce(events, {"op": "update", "scheduled_message": row.to_dict()})
            extra = Attachment.objects.create(
                realm=owner.user.realm,
                owner=owner.user,
                path_id=f"{owner.user.realm_id}/synthetic/{id}/Überblick%20file.rs",
                is_realm_public=False,
                file_name="Überblick file.rs",
                size=9,
            )
            try:
                second = f"[日本語](/user_uploads/{extra.path_id}?download=1)"
                content = f"سلام **دنیا**.\n\nCheck `x < y && y > 0`.\n{link}\n{second}\n{link}"
                multiple = request(
                    proxy, owner, "PATCH", detail, upstream, body=urlencode({"content": content})
                )
                row = ScheduledMessage.objects.get(id=id, sender=owner.user)
                assert set(row.attachment_set.all()) == {attachment, extra}
                anchor = f'<a href="/user_uploads/{attachment.path_id}">doc.txt</a>'
                other = f'<a href="/user_uploads/{extra.path_id}?download=1">日本語</a>'
                assert row.rendered_content == (
                    "<p>سلام <strong>دنیا</strong>.</p>\n"
                    "<p>Check <code>x &lt; y &amp;&amp; y &gt; 0</code>.<br>\n"
                    f"{anchor}<br>\n{other}<br>\n{anchor}</p>"
                )
                announce(events, {"op": "update", "scheduled_message": row.to_dict()})
                mixed = request(
                    proxy,
                    owner,
                    "PATCH",
                    f"{WEB}/{id}",
                    upstream,
                    body=urlencode({"content": f"See: **one** {link} & *two* {second}. `x < y`"}),
                )
                row = ScheduledMessage.objects.get(id=id, sender=owner.user)
                assert set(row.attachment_set.all()) == {attachment, extra}
                assert row.rendered_content == (
                    f"<p>See: <strong>one</strong> {anchor} &amp; <em>two</em> {other}. "
                    "<code>x &lt; y</code></p>"
                )
                announce(events, {"op": "update", "scheduled_message": row.to_dict()})
                blocks = f"Intro\r\n### **عنوان** {second} ###\rFirst\tline\nNext\n* * *\n  \n#\r\n{link}"
                headings = request(
                    proxy, owner, "PATCH", detail, upstream, body=urlencode({"content": blocks})
                )
                row = ScheduledMessage.objects.get(id=id, sender=owner.user)
                assert row.content == blocks and set(row.attachment_set.all()) == {
                    attachment,
                    extra,
                }
                assert row.rendered_content == (
                    f"<p>Intro</p>\n<h3><strong>عنوان</strong> {other}</h3>\n"
                    f"<p>First   line<br>\nNext</p>\n<hr>\n<h1>{anchor}</h1>"
                )
                announce(events, {"op": "update", "scheduled_message": row.to_dict()})
                reduced = request(
                    proxy,
                    owner,
                    "PATCH",
                    detail,
                    upstream,
                    body=urlencode({"content": f"{link} `{second}`"}),
                )
                row = ScheduledMessage.objects.get(id=id, sender=owner.user)
                assert row.has_attachment and row.attachment_set.get() == attachment
                assert row.rendered_content == f"<p>{anchor} <code>{second}</code></p>"
                announce(events, {"op": "update", "scheduled_message": row.to_dict()})
            finally:
                extra.delete()
            cleared = request(
                proxy, owner, "PATCH", detail, upstream, body=urlencode({"content": "An *edit*"})
            )
            row = ScheduledMessage.objects.get(id=id, sender=owner.user)
            assert not row.has_attachment and not row.attachment_set.exists()
            assert row.rendered_content == "<p>An <em>edit</em></p>"
            announce(events, {"op": "update", "scheduled_message": row.to_dict()})
            long_message = "س" * settings.MAX_MESSAGE_LENGTH
            shortened = request(
                proxy,
                owner,
                "PATCH",
                detail,
                upstream,
                body=urlencode({"content": f"{long_message}\n{link}"}),
            )
            row = ScheduledMessage.objects.get(id=id, sender=owner.user)
            suffix = "\n[message truncated]"
            prefix = long_message[: -len(suffix)]
            assert row.content == prefix + suffix
            assert row.rendered_content == f"<p>{prefix}<br>{suffix}</p>"
            assert not row.has_attachment and not row.attachment_set.exists()
            announce(events, {"op": "update", "scheduled_message": row.to_dict()})
            attachment.owner = peer.user
            attachment.save(update_fields=["owner"])
            private = request(
                proxy, owner, "PATCH", detail, upstream, body=urlencode({"content": link})
            )
            row = ScheduledMessage.objects.get(id=id, sender=owner.user)
            assert (
                row.content == link and not row.has_attachment and not row.attachment_set.exists()
            )
            announce(events, {"op": "update", "scheduled_message": row.to_dict()})
            # This rule can match the otherwise plain paragraph, so Rust
            # must leave rendering and the update to Django.
            rule = RealmFilter.objects.create(
                realm=owner.user.realm,
                pattern="Ticket[ ](?P<id>[0-9]+)",
                url_template="https://example.com/ticket/{id}",
            )
            try:
                unsupported = request(
                    proxy,
                    owner,
                    "PATCH",
                    detail,
                    fallback,
                    body=urlencode({"content": "## Ticket 123\n---"}),
                )
                row = ScheduledMessage.objects.get(id=id, sender=owner.user)
                assert 'href="https://example.com/ticket/123"' in row.rendered_content
                announce(events, {"op": "update", "scheduled_message": row.to_dict()})
                # A recipient-only edit must check the previous text.
                rerouted = request(
                    proxy,
                    owner,
                    "PATCH",
                    detail,
                    fallback,
                    body=urlencode({"to": json.dumps([peer.id])}),
                )
                row = ScheduledMessage.objects.get(id=id, sender=owner.user)
                assert 'href="https://example.com/ticket/123"' in row.rendered_content
                announce(events, {"op": "update", "scheduled_message": row.to_dict()})
            finally:
                rule.delete()
            cancel(proxy, owner, events, id)
            attachment.owner = owner.user
            attachment.save(update_fields=["owner"])
            assert not owner.user.translate_emoticons
            caption = f"## ***گزارش*** [فایل](/user_uploads/{attachment.path_id}) و `x`.\n___\n🚀 :rocket: `:rocket:` <3 (:"
            caption += "\n\n\t<h1> & :rocket:\n    **literal**"
            caption += "\n```text\n:smile: & <x>  \n```"
            caption += "\n> **سلام**\n>> :rocket:\ncontinued"
            caption += "\n\n۲. **اول**\n۳. دوم\n- Top\n  + :rocket:\n- End"
            greeting = "دُرود؛ Καλημέρα！你好。नमस्ते cafe\u0301"
            caption += f"\n\n{greeting}"
            caption += "\nSee example.com/help or email help@example.org."
            caption += '\n[راهنما](https://example.org/help?lang=fa&v=1 "نسخهٔ جدید")'
            caption += "\nجلسه <time:2024-03-01T01:15+03:30>"
            name = peer.user.full_name
            caption += f"\n@**{name}|{peer.id}**"
            mentioned = f'<span class="user-mention" data-user-id="{peer.id}">@{name}</span>'
            silent = f'<span class="user-mention silent" data-user-id="{peer.id}">{name}</span>'
            # URL embeds are queued at delivery, not when scheduling.
            assert (
                events.channel.queue_declare("embed_links", durable=True).method.message_count == 0
            )
            created = request(
                proxy,
                owner,
                "POST",
                API,
                upstream,
                body=urlencode(
                    {
                        "type": "direct",
                        "to": json.dumps([peer.id]),
                        "content": caption,
                        "scheduled_delivery_timestamp": when,
                        "read_by_sender": "true",
                    }
                ),
            )
            id = json.loads(created[1])["scheduled_message_id"]
            row = ScheduledMessage.objects.get(id=id, sender=owner.user)
            assert row.has_attachment and row.attachment_set.get() == attachment
            assert row.read_by_sender and row.content == caption
            rocket = '<span aria-label="rocket" class="emoji emoji-1f680" role="img" title="rocket">:rocket:</span>'
            assert row.rendered_content == (
                "<h2><strong><em>گزارش</em></strong> "
                f'<a href="/user_uploads/{attachment.path_id}">فایل</a> و <code>x</code>.</h2>\n<hr>\n'
                f"<p>{rocket} {rocket} <code>:rocket:</code> &lt;3 (:</p>"
                '\n<div class="codehilite"><pre><span></span><code>&lt;h1&gt; &amp; :rocket:\n'
                "**literal**\n</code></pre></div>"
                '\n\n<div class="codehilite" data-code-language="Text only"><pre><span></span><code>:smile: &amp; &lt;x&gt;\n</code></pre></div>'
                "\n<blockquote>\n<p><strong>سلام</strong></p>\n"
                f"<blockquote>\n<p>{rocket}<br>\ncontinued</p>\n</blockquote>\n</blockquote>"
                '\n<ol start="۲">\n<li><strong>اول</strong></li>\n<li>دوم</li>\n</ol>'
                f"\n<ul>\n<li>Top<ul>\n<li>{rocket}</li>\n</ul>\n</li>\n<li>End</li>\n</ul>"
                f"\n<p>{greeting}<br>\n"
                'See <a href="http://example.com/help">example.com/help</a> or email '
                '<a href="mailto:help@example.org">help@example.org</a>.<br>\n'
                '<a href="https://example.org/help?lang=fa&amp;v=1" title="نسخهٔ جدید">راهنما</a><br>\n'
                'جلسه <time datetime="2024-02-29T21:45:00Z">2024-03-01T01:15+03:30</time><br>\n'
                f"{mentioned}</p>"
            )
            announce(events, {"op": "add", "scheduled_messages": [row.to_dict()]})
            rendered_edits: list[ReadResult] = []
            document = f"[فایل](/user_uploads/{attachment.path_id})"

            def check_document(path: str, visible: bool, source: str, html: str) -> None:
                response = request(
                    proxy,
                    owner,
                    "PATCH",
                    f"{path}/{id}",
                    upstream,
                    body=urlencode({"content": source}),
                )
                rendered_edits.append(response)
                row = ScheduledMessage.objects.get(id=id, sender=owner.user)
                assert row.content == source and row.has_attachment == visible
                assert list(row.attachment_set.all()) == ([attachment] if visible else [])
                assert row.rendered_content == html, (source, row.rendered_content, html)
                announce(events, {"op": "update", "scheduled_message": row.to_dict()})

            href = f"user_uploads/{attachment.path_id}?download=1&version=2"
            absolute = f"{owner.user.realm.url}/{href}"
            escaped_url = absolute.replace("&", "&amp;")
            escaped_href = href.replace("&", "&amp;")
            check_document(WEB, False, f"`{absolute}`", f"<p><code>{escaped_url}</code></p>")
            check_document(
                API,
                True,
                f"File {absolute}.",
                f'<p>File <a href="{escaped_href}">{escaped_url}</a>.</p>',
            )
            check_document(
                WEB,
                False,
                "[A & B](example.org/docs) [Email](team@example.org) [Help](/help)",
                '<p><a href="http://example.org/docs">A &amp; B</a> '
                '<a href="mailto:team@example.org">Email</a> <a href="/help">Help</a></p>',
            )
            check_document(
                WEB,
                False,
                "<time:2021-02-29> <time:2020-W53-7>",
                '<p>&lt;time:2021-02-29&gt; <time datetime="2021-01-03T00:00:00Z">2020-W53-7</time></p>',
            )
            check_document(
                WEB,
                False,
                f"Hi @**{name.lower()}** @_**|{peer.id}**\n> @**|{peer.id}**",
                f"<p>Hi {mentioned} {silent}</p>\n<blockquote>\n<p>{silent}</p>\n</blockquote>",
            )
            persian_id = str(peer.id).translate(str.maketrans("0123456789", "۰۱۲۳۴۵۶۷۸۹"))
            check_document(
                API,
                False,
                f"@**{name}|{persian_id}** @_**|٠{persian_id}**",
                f"<p>{mentioned} {silent}</p>",
            )
            check_document(
                API,
                False,
                f"@**all** @**topic** `@**|{peer.id}**`",
                '<p><span class="user-mention channel-wildcard-mention" data-user-id="*">@all</span> '
                f'<span class="topic-mention">@topic</span> <code>@**|{peer.id}**</code></p>',
            )
            assert (
                events.channel.queue_declare("embed_links", passive=True).method.message_count == 0
            )
            for path, visible in ((WEB, False), (API, True)):
                literal = f"`snippet` {document}"
                suffix = f" and {document}" if visible else ""
                link = (
                    f' and <a href="/user_uploads/{attachment.path_id}">فایل</a>' if visible else ""
                )
                check_document(
                    path,
                    visible,
                    f"Code: `` {literal} ``{suffix}.",
                    f"<p>Code: <code> {literal} </code>{link}.</p>",
                )
            from zerver.lib.markdown import markdown_convert

            for path, visible, source in (
                (WEB, False, f"Code: `` `snippet`\n{document}\n<&> ``.\nNext line."),
                (API, True, f"> Code: `first\n> {document}\n> last` and {document}."),
            ):
                rendered = markdown_convert(
                    source,
                    message_realm=owner.user.realm,
                    acting_user=owner.user,
                    no_previews=True,
                ).rendered_content
                check_document(path, visible, source, rendered)
            check_document(
                WEB,
                False,
                "A & B &amp; &lt; &#38; &#x1F680; `<&amp;>`",
                "<p>A &amp; B &amp; &lt; &#38; &#x1F680; <code>&lt;&amp;amp;&gt;</code></p>",
            )
            for outer, inner, path, visible in (
                ("quote", "text", WEB, False),
                ("spoiler Intro", "text", API, True),
                ("quote", "quoted", WEB, True),
                ("quote", "spoiler Secret", API, False),
                ("spoiler Intro", "quote", WEB, True),
                ("spoiler Intro", "spoiler Secret", API, False),
            ):
                nested = (
                    f"{document}\n@**{name}|{peer.id}**\nA < B & #123"
                    if inner == "text"
                    else "**Nested**"
                )
                after = f"After {document}" if visible else "After"
                source = f"First\n~~~{outer}\nBefore\n```{inner}\n{nested}\n```\n{after}\n~~~\nLast"
                reference = markdown_convert(
                    source, message_realm=owner.user.realm, acting_user=owner.user
                )
                check_document(path, visible, source, reference.rendered_content)
            for path, visible in ((WEB, False), (API, True)):
                text = document if visible else f"`{document}`"
                quote = f"{greeting}\n> ## فایل\n>\n>> {text}\n\n> End"
                quoted = (
                    f'<a href="/user_uploads/{attachment.path_id}">فایل</a>'
                    if visible
                    else f"<code>{document}</code>"
                )
                check_document(
                    path,
                    visible,
                    quote,
                    f"<p>{greeting}</p>\n<blockquote>\n<h2>فایل</h2>\n"
                    f"<blockquote>\n<p>{quoted}</p>\n</blockquote>\n</blockquote>\n"
                    "<blockquote>\n<p>End</p>\n</blockquote>",
                )
            for path, visible in ((WEB, False), (API, True)):
                text = document if visible else f"`{document}`"
                items = f"Files\n1. First\n  3. {text}\n2. Next\n\n3. Last"
                item = (
                    f'<a href="/user_uploads/{attachment.path_id}">فایل</a>'
                    if visible
                    else f"<code>{document}</code>"
                )
                check_document(
                    path,
                    visible,
                    items,
                    '<p>Files</p>\n<ol>\n<li>First<ol start="3">\n'
                    f"<li>{item}</li>\n</ol>\n</li>\n<li>\n<p>Next</p>\n</li>\n"
                    "<li>\n<p>Last</p>\n</li>\n</ol>",
                )
            # Only links in visible cells should survive the table parser.
            for path, visible in ((WEB, False), (API, True)):
                last = document if visible else f"none | {document}"
                table = f"| Item | File |\n| :-- | --: |\n| `a|b` | {last} |"
                table += f"\n\n    {document}\n    :rocket: & <x>"
                cell = (
                    f'<a href="/user_uploads/{attachment.path_id}">فایل</a>' if visible else "none"
                )
                check_document(
                    path,
                    visible,
                    table,
                    '<table>\n<thead>\n<tr>\n<th style="text-align: left;">Item</th>\n'
                    '<th style="text-align: right;">File</th>\n</tr>\n</thead>\n<tbody>\n<tr>\n'
                    '<td style="text-align: left;"><code>a|b</code></td>\n'
                    f'<td style="text-align: right;">{cell}</td>\n</tr>\n</tbody>\n</table>'
                    f'\n<div class="codehilite"><pre><span></span><code>{document}\n'
                    ":rocket: &amp; &lt;x&gt;\n</code></pre></div>",
                )
            realm_id = owner.user.realm_id
            assert "rocket" not in get_name_keyed_dict_for_active_realm_emoji(realm_id)
            realm = owner.user.realm
            previous_language = realm.default_code_block_language
            try:
                for path, language in ((WEB, "text"), (API, "")):
                    realm.default_code_block_language = language
                    realm.save(update_fields=["default_code_block_language"])
                    # The normalizer strips Markdown control bytes before
                    # recognizing a fence and applying the realm's default.
                    delimiter = "~~\x02~" if language else "~~~"
                    fenced = f"intro\n{delimiter}\n{document}\n🚀"
                    response = request(
                        proxy,
                        owner,
                        "PATCH",
                        f"{path}/{id}",
                        upstream,
                        body=urlencode({"content": fenced}),
                    )
                    rendered_edits.append(response)
                    row = ScheduledMessage.objects.get(id=id, sender=owner.user)
                    assert row.content == fenced and not row.has_attachment
                    assert not row.attachment_set.exists()
                    attribute = ' data-code-language="Text only"' if language else ""
                    assert row.rendered_content == (
                        f'<p>intro</p>\n<div class="codehilite"{attribute}><pre><span></span><code>{document}\n'
                        "🚀\n</code></pre></div>"
                    )
                    announce(events, {"op": "update", "scheduled_message": row.to_dict()})
            finally:
                realm.default_code_block_language = previous_language
                realm.save(update_fields=["default_code_block_language"])
            custom = RealmEmoji.objects.create(
                realm=owner.user.realm,
                author=owner.user,
                name="rocket",
                file_name="test.png",
                is_animated=True,
            )
            try:
                url = get_emoji_url("test.png", realm_id)
                image = f'<img alt=":rocket:" class="emoji" src="{url}" title="rocket">'
                smile = '<span aria-label="slight smile" class="emoji emoji-1f642" role="img" title="slight smile">:slight_smile:</span>'
                for path, expected in ((WEB, image), (API, rocket)):
                    owner.user.translate_emoticons = path == WEB
                    owner.user.save(update_fields=["translate_emoticons"])
                    face = smile if owner.user.translate_emoticons else ":)"
                    if path == API:
                        custom.deactivated = True
                        custom.save(update_fields=["deactivated"])
                    active = get_name_keyed_dict_for_active_realm_emoji(realm_id)
                    assert ("rocket" in active) == (expected == image)
                    content = "**:rocket:** 🚀 :unknown_emoji: `🚀 :)` :)"
                    response = request(
                        proxy,
                        owner,
                        "PATCH",
                        f"{path}/{id}",
                        upstream,
                        body=urlencode({"content": content}),
                    )
                    rendered_edits.append(response)
                    row = ScheduledMessage.objects.get(id=id, sender=owner.user)
                    assert row.content == content and not row.has_attachment
                    assert not row.attachment_set.exists()
                    assert (
                        row.rendered_content
                        == f"<p><strong>{expected}</strong> {rocket} :unknown_emoji: <code>🚀 :)</code> {face}</p>"
                    )
                    announce(events, {"op": "update", "scheduled_message": row.to_dict()})
            finally:
                owner.user.translate_emoticons = False
                owner.user.save(update_fields=["translate_emoticons"])
                custom.delete()
                cancel(proxy, owner, events, id)
        finally:
            attachment.delete()
        return [
            *invalid,
            *rendered_edits,
            ignored,
            denied,
            past,
            sent,
            failed,
            move,
            *policies,
            linked,
            retained,
            multiple,
            mixed,
            headings,
            reduced,
            cleared,
            shortened,
            private,
            unsupported,
            rerouted,
        ]

    def compose(
        upstream: str,
    ) -> tuple[APIScheduledDirectMessageDict, tuple[ReadResult, ...], tuple[ReadResult, ...]]:
        initial = create(
            proxy, owner, peer, events, when, upstream if direct_writes else django_address
        )
        snapshot(proxy, owner, [initial], upstream)
        id = initial["scheduled_message_id"]
        edit_upstream = (
            django_address if upstream == django_address else f"{upstream} : {django_address}"
        )
        edit(
            proxy,
            owner,
            peer,
            events,
            id,
            EDITED,
            when + 1_800,
            upstream if direct_writes else edit_upstream,
        )
        writes = reschedule(proxy, owner, peer, events, id, when + 3_600, upstream)
        revised = card(id, owner, peer, EDITED, when + 3_600)
        snapshot(proxy, peer, [], upstream)
        return revised, snapshot(proxy, owner, [revised], upstream), writes

    ready(django_address)
    proxy.assert_untrusted_tls_rejected(owner.host, API)
    reference_edits = direct_edits(django_address) if direct_writes else []
    if direct_writes:
        reference_edits.extend(
            pending_thumbnail_edits(proxy, owner, peer, events, when, django_address)
        )
    if channel_writes:
        reference_edits.extend(channel_edits(proxy, owner, peer, events, when, django_address))
        reference_alerts: list[dict[str, object]] = []
        reference_edits.extend(
            bot_channel_edits(proxy, owner, events, when, django_address, reference_alerts)
        )
        reference_edits.extend(guest_edits(proxy, owner, events, when, django_address))
        reference_edits.extend(attachment_access(proxy, owner, peer, events, when, django_address))
    original, response, original_writes = compose(django_address)
    cancel(proxy, owner, events, original["scheduled_message_id"])
    snapshot(proxy, owner, [], django_address)

    with rust_http_service(
        listener_settings(directory, broker, owner, direct_writes, channel_writes)
    ) as port:
        rust = f"127.0.0.1:{port}"
        proxy.enable_routes((ROUTE,), port, upstreams_per_route=2)
        ready(rust)
        if direct_writes:
            edits = direct_edits(rust)
            edits.extend(pending_thumbnail_edits(proxy, owner, peer, events, when, rust))
            if channel_writes:
                edits.extend(channel_edits(proxy, owner, peer, events, when, rust))
                alerts: list[dict[str, object]] = []
                edits.extend(bot_channel_edits(proxy, owner, events, when, rust, alerts))
                assert alerts == reference_alerts
                edits.extend(guest_edits(proxy, owner, events, when, rust))
                edits.extend(attachment_access(proxy, owner, peer, events, when, rust))
            for actual, expected in zip(edits, reference_edits, strict=True):
                assert actual[:2] == expected[:2]
                compare_read_headers(actual, expected, "scheduled edits")
        revised, responses, writes = compose(rust)
        same_card(responses, response, same_id=False)
        for index, (actual, expected) in enumerate(zip(writes, original_writes, strict=True)):
            assert actual[:2] == expected[:2], index
            compare_read_headers(actual, expected, f"scheduled-message reschedule {index + 1}")
        cancel(proxy, owner, events, revised["scheduled_message_id"])
        snapshot(proxy, owner, [], rust)
        kept, original_kept_responses, _ = compose(rust)

    kept_id = kept["scheduled_message_id"]
    for path in (API, WEB):
        failed = request(proxy, owner, "GET", path, rust, status=502)
        assert json.loads(failed[1]) == json.loads(proxy.error_body())
        assert request(proxy, owner, "HEAD", path, rust, status=502)[1] == b""
        headers = owner.basic if path == API else owner.web
        failed_write = proxy.request(
            "PATCH",
            owner.host,
            {**headers, "Content-Type": "application/x-www-form-urlencoded"},
            f"{path}/{kept_id}",
            body=urlencode({"scheduled_delivery_timestamp": when + 14_400}),
        )
        assert failed_write[0] == 502
        assert json.loads(failed_write[1]) == json.loads(proxy.error_body())
    assert card(kept_id, owner, peer, EDITED, when + 3_600) == kept
    events.assert_empty()

    proxy.disable_route(ROUTE)
    ready(django_address)
    restored = snapshot(proxy, owner, [kept], django_address)
    same_card(restored, original_kept_responses, same_id=True)
    latest = edit(proxy, owner, peer, events, kept_id, RETAINED, when + 7_200, django_address)
    snapshot(proxy, owner, [latest], django_address)
    cancel(proxy, owner, events, kept_id)
    snapshot(proxy, owner, [], django_address)
    expected_events = 302 if channel_writes else 152 if direct_writes else 16
    assert events.count == expected_events, (events.count, expected_events)
    print(
        "Scheduled-message composition and rollback passed; "
        f"{events.count} real private owner events and {proxy.requests} TLS requests."
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", type=Path, required=True)
    parser.add_argument(
        "--redis-server", type=Path, help="run the separate write accounting rehearsal"
    )
    parser.add_argument("--direct-writes", action="store_true")
    parser.add_argument("--channel-writes", action="store_true")
    parser.add_argument("--memcached", type=Path)
    for name in ("nginx", "uwsgi", "venv", "openssl", "rabbitmq-server", "epmd"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    args = parser.parse_args()
    if args.channel_writes or args.redis_server:
        args.direct_writes = True
    root = args.fixture_root.resolve(strict=True)
    validate_local_root(root)
    if socket.if_nameindex() != [(1, "lo")]:
        raise RuntimeError("private loopback only")
    if any(name.startswith("ZULIP_RUST_") and name != "ZULIP_RUST_HTTP_BIN" for name in os.environ):
        raise RuntimeError("use a scrubbed environment with only ZULIP_RUST_HTTP_BIN configured")
    validate_fixture(root)
    django.setup()
    verify_private_database()

    from zerver.models import ScheduledMessage, UserProfile

    assert settings.TORNADO_PROCESSES == 1, "use one private notification queue"
    owner_user: UserProfile = UserProfile.objects.get(
        realm__string_id="zulip", delivery_email="hamlet@zulip.com"
    )
    peer_user: UserProfile = UserProfile.objects.get(
        realm=owner_user.realm, delivery_email="cordelia@zulip.com"
    )
    assert not ScheduledMessage.objects.filter(sender__in=(owner_user, peer_user)).exists()

    with (
        tempfile.TemporaryDirectory(prefix="schedule-", dir=root) as tmp,
        actor(owner_user) as owner,
        actor(peer_user) as peer,
    ):
        directory = Path(tmp)
        with (
            shared_cache(directory, args.memcached) if args.direct_writes else nullcontext(),
            (
                private_redis(directory, args.redis_server) if args.redis_server else nullcontext()
            ) as quota_fixture,
            private_activity_broker(directory / "broker", args.rabbitmq_server, args.epmd) as (
                broker,
                channel,
            ),
            private_read_proxy(
                ROOT,
                directory,
                args.nginx,
                args.uwsgi,
                args.venv,
                (DIRECT_MAP if args.direct_writes else MAP,),
                openssl_bin=args.openssl,
                activity=broker,
                shared_test_cache=args.direct_writes,
                quota=quota_fixture[1] if quota_fixture is not None else None,
            ) as proxy,
        ):
            if quota_fixture is not None:
                db, quota = quota_fixture
                check_accounting(
                    proxy,
                    owner,
                    peer,
                    Events(channel, owner),
                    ActivityObserver(channel, broker.shards),
                    QuotaCounter(db, quota, owner.id),
                    {
                        **listener_settings(directory, broker, owner, True, args.channel_writes),
                        **rust_quota_environment(quota),
                    },
                )
                return
            exercise(
                proxy,
                directory,
                owner,
                peer,
                Events(channel, owner),
                broker,
                args.direct_writes,
                args.channel_writes,
            )


if __name__ == "__main__":
    main()

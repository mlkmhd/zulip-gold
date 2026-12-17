# ruff: noqa: INP001
"""Compare channel creation, default permissions and recipient events through TLS."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import Stream

MAP = "channel-create-write-map.conf"
ROUTES = "channel-create-write-routes.conf"
CONFIG = "ZULIP_RUST_CHANNEL_CREATE_WRITES"
API = "/api/v1/channels/create"
WEB = "/json/channels/create"
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
OK = {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from django.db.models import Max

    from zerver.lib.streams import (
        get_anonymous_group_membership_dict_for_streams,
        render_stream_description,
        stream_to_dict,
    )
    from zerver.lib.user_groups import get_system_user_group_by_name
    from zerver.models import (
        ChannelFolder,
        RealmAuditLog,
        RealmFilter,
        Recipient,
        Stream,
        UserGroup,
        UserProfile,
    )
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups
    from zerver.models.realm_audit_logs import AuditLogEventType

    realm = member.user.realm
    client = get_client("website")
    original_public = realm.can_create_public_channel_group_id
    original_private = realm.can_create_private_channel_group_id
    linkifiers = RealmFilter.objects.filter(realm=realm)
    original_linkifiers = list(linkifiers)
    members = get_system_user_group_by_name(SystemGroups.MEMBERS, realm.id)
    admins = get_system_user_group_by_name(SystemGroups.ADMINISTRATORS, realm.id)
    nobody = get_system_user_group_by_name(SystemGroups.NOBODY, realm.id)
    everyone = get_system_user_group_by_name(SystemGroups.EVERYONE, realm.id)
    audiences = {
        False: set(
            UserProfile.objects.filter(realm=realm, is_active=True)
            .exclude(role=600)
            .values_list("id", flat=True)
        ),
        True: set(realm.get_admin_users_and_bots().values_list("id", flat=True)),
    }
    folder = ChannelFolder.objects.create(
        name="Stage three channel create folder",
        description="",
        realm=realm,
        order=(ChannelFolder.objects.filter(realm=realm).aggregate(Max("order"))["order__max"] or 0)
        + 1,
    )
    replies: list[dict[str, object]] = []
    normalized_events: list[dict[str, object]] = []
    channels: list[Stream] = []
    charges = dict.fromkeys(counters, 0)

    def ready() -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request(
                "POST", member.host, FORM, API, body="name=sample&subscribers=[]"
            )[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        alias: str,
        upstream: str,
        fields: dict[str, str],
        *,
        actor: Actor = member,
        status: int = 200,
    ) -> tuple[dict[str, object], float]:
        counter = counters[actor.id]
        headers = actor.basic if alias == API else actor.web
        before = counter.sample()
        since = int(time())
        started = perf_counter()
        response, peer = proxy.observe(
            "POST",
            actor.host,
            {**headers, **FORM},
            f"{alias}?client=website&extra=1",
            body=urlencode({"subscribers": "[]", **fields}),
        )
        elapsed = (perf_counter() - started) * 1000
        reply = json.loads(response[1])
        if response[0] == 200 and isinstance(reply.get("id"), int):
            channels.append(Stream.objects.get(id=reply["id"], realm=realm))
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, alias, status=status)
        charges[actor.id] += 1
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="create_channel",
            since=since,
            label=alias,
        )
        return reply, elapsed

    def create(
        alias: str,
        upstream: str,
        name: str,
        *,
        private: bool = False,
        actor: Actor = member,
        details: bool = False,
    ) -> float:
        description = "Some **information**.\nNext part." if details else ""
        fields = {"name": name, "description": description, "invite_only": json.dumps(private)}
        if details:
            fields.update(
                folder_id=str(folder.id),
                default_push_notifications="true",
                topics_policy='"disable_empty_topic"',
            )
        reply, elapsed = request(alias, upstream, fields, actor=actor)
        id = reply.pop("id")
        assert reply == OK
        stream = channels[-1]
        assert stream.id == id
        assert stream.name == name.strip() and stream.creator_id == actor.id
        assert stream.invite_only is private
        assert stream.history_public_to_subscribers is (not private)
        assert stream.description == description.replace("\n", " ")
        assert stream.rendered_description == render_stream_description(
            stream.description, realm, acting_user=actor.user
        )
        assert stream.can_administer_channel_group.direct_members.get().id == actor.id
        assert stream.can_add_subscribers_group_id == nobody.id
        assert stream.can_remove_subscribers_group_id == admins.id
        assert stream.can_create_topic_group_id == stream.can_send_message_group_id == everyone.id
        assert stream.default_push_notifications is details
        assert stream.subscriber_count == 0 and stream.first_message_id is None
        assert stream.folder_id == (folder.id if details else None)
        assert stream.topics_policy == (3 if details else 1)
        assert (
            stream.recipient is not None
            and stream.recipient.type == Recipient.STREAM
            and stream.recipient.type_id == stream.id
        )
        audit = RealmAuditLog.objects.get(
            modified_stream=stream, event_type=AuditLogEventType.CHANNEL_CREATED
        )
        assert audit.acting_user_id == actor.id and audit.extra_data == {}
        notice = events.next()
        assert set(notice["users"]) == audiences[private] | {actor.id}
        event = notice["event"]
        projection = event.pop("streams")
        assert event == {"type": "stream", "op": "create", "for_unarchiving": False}
        assert projection == [
            stream_to_dict(stream, None, get_anonymous_group_membership_dict_for_streams([stream]))
        ]
        payload = projection[0]
        payload.pop("stream_id")
        payload.pop("date_created")
        normalized_events.append(payload)
        events.count += 1
        events.assert_empty()
        return elapsed

    def cleanup() -> None:
        while channels:
            row = channels.pop()
            manager = row.can_administer_channel_group_id
            recipient = row.recipient_id
            RealmAuditLog.objects.filter(modified_stream=row).delete()
            row.delete()
            Recipient.objects.filter(id=recipient).delete()
            UserGroup.objects.filter(id=manager).delete()

    def replay(upstream: str, fallback: str) -> float:
        create(API, upstream, "  Stage three channel public  ")
        duplicate, _ = request(WEB, fallback, {"name": "stage three channel public"}, status=409)
        replies.append(duplicate)
        denied, _ = request(
            API, fallback, {"name": "Stage three unauthorized", "invite_only": "true"}, status=400
        )
        replies.append(denied)
        create(
            WEB, upstream, "Stage three channel private", actor=admin, private=True, details=True
        )
        elapsed = [create(API, upstream, f"stage-three-new-channel-{n}") for n in range(5)]
        cleanup()
        return median(elapsed[1:])

    try:
        linkifiers.delete()
        realm.can_create_public_channel_group = members
        realm.can_create_private_channel_group = admins
        realm.save(
            update_fields=["can_create_public_channel_group", "can_create_private_channel_group"]
        )
        ready()
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, replies = replies, []
        reference_events, normalized_events = normalized_events, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready()
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert replies == reference
            assert normalized_events == reference_events
        before = counters[member.id].sample()
        assert (
            proxy.request(
                "POST", member.host, {**member.web, **FORM}, WEB, body="name=example&subscribers=[]"
            )[0]
            == 502
        )
        assert counters[member.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        ready()
        create(WEB, proxy.django_address, "Stage three channel rollback")
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        print(
            f"{proxy.requests} channel creation TLS requests, {activity.count} quota charges and activities, {events.count} ordered creation events and audit records"
        )
        print(f"Median channel creation: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        cleanup()
        folder.delete()
        RealmFilter.objects.bulk_create(original_linkifiers)
        realm.can_create_public_channel_group_id = original_public
        realm.can_create_private_channel_group_id = original_private
        realm.save(
            update_fields=["can_create_public_channel_group", "can_create_private_channel_group"]
        )

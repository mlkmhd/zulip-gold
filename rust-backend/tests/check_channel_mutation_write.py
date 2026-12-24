# ruff: noqa: INP001
"""Compare channel updates, icon deletion and reversible archive through TLS."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING
from urllib.parse import urlencode
from uuid import uuid4

from check_draft_workflow import Actor, Events
from django.db.models import Max
from django.utils.timezone import now
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import Stream
    from zerver.models.realm_audit_logs import AuditLogEventType

CONFIG = "ZULIP_RUST_CHANNEL_MUTATION_WRITES"
MAP = "channel-mutation-write-map.conf"
ROUTES = ("channel-details-routes.conf", "channel-icon-routes.conf")
FORM = {"Content-Type": "application/x-www-form-urlencoded"}
OK = {"result": "success", "msg": ""}


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.streams import (
        can_access_stream_metadata_user_ids,
        create_stream_if_needed,
        render_stream_description,
    )
    from zerver.lib.user_groups import get_system_user_group_by_name
    from zerver.models import (
        ArchivedAttachment,
        ArchivedMessage,
        ArchiveTransaction,
        Attachment,
        ChannelEmailAddress,
        ChannelFolder,
        Message,
        RealmAuditLog,
        RealmFilter,
        Recipient,
        Subscription,
        UserGroup,
    )
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups
    from zerver.models.realm_audit_logs import AuditLogEventType

    realm = member.user.realm
    client = get_client("website")
    normal = realm.send_channel_events_messages
    linkifiers = RealmFilter.objects.filter(realm=realm)
    original_linkifiers = list(linkifiers)
    nobody = get_system_user_group_by_name(SystemGroups.NOBODY, realm.id)
    folder = ChannelFolder.objects.create(
        name="Stage three channel mutation folder",
        description="",
        realm=realm,
        order=(ChannelFolder.objects.filter(realm=realm).aggregate(Max("order"))["order__max"] or 0)
        + 1,
    )
    charges = dict.fromkeys(counters, 0)
    channels: list[Stream] = []
    archives: list[ArchiveTransaction] = []
    replies: list[dict[str, object]] = []

    def channel(name: str, *, private: bool = False, web_public: bool = False) -> Stream:
        row, created = create_stream_if_needed(
            realm,
            name,
            acting_user=member.user,
            invite_only=private,
            is_web_public=web_public,
            can_subscribe_group=nobody,
            can_add_subscribers_group=nobody,
        )
        assert created
        channels.append(row)
        # Creation happened in the parent fixture process, outside the proxy's broker.
        Subscription.objects.create(
            user_profile=member.user, recipient_id=row.recipient_id, is_user_active=True
        )
        return row

    def request(
        target: Stream,
        method: str,
        upstream: str,
        *,
        actor: Actor = member,
        web: bool = False,
        icon: bool = False,
        fields: dict[str, str] | None = None,
        status: int = 200,
    ) -> float:
        typed = method == "PATCH" or icon
        label = (
            "delete_channel_icon"
            if icon
            else "update_stream_backend"
            if typed
            else "deactivate_stream_backend"
        )
        base = "/json" if web else "/api/v1"
        suffix = "/icon" if icon else ""
        path = f"{base}/streams/{target.id}{suffix}?client=website&extra=1"
        headers = actor.web if web else actor.basic
        counter = counters[actor.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            method, actor.host, {**headers, **FORM}, path, body=urlencode(fields or {})
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1], path)
        body = json.loads(response[1])
        if status == 200:
            assert body == (OK | {"ignored_parameters_unsupported": ["extra"]} if typed else OK), (
                body
            )
        else:
            replies.append(body)
        counter.record_allowed(before, response, path, status=status)
        charges[actor.id] += 1
        activity.expect(user_id=actor.id, client_id=client.id, query=label, since=since, label=path)
        return elapsed

    def expect(target: Stream, payload: dict[str, object]) -> None:
        notice = events.next()
        assert set(notice["users"]) == can_access_stream_metadata_user_ids(target)
        assert notice["event"] == {"type": "stream", **payload}, notice
        events.count += 1

    def update(
        target: Stream,
        actor: Actor,
        prop: str,
        old: object,
        new: object,
        *,
        audit_type: AuditLogEventType = AuditLogEventType.CHANNEL_PROPERTY_CHANGED,
        label: object | None = None,
        rendered: str | None = None,
    ) -> None:
        result: dict[str, object] = {
            "op": "update",
            "stream_id": target.id,
            "name": target.name,
            "property": "icon_url" if prop == "icon_key" else prop,
            "value": label if label is not None else new,
        }
        if rendered is not None:
            result["rendered_description"] = rendered
        expect(target, result)
        expected = {"1": old, "2": new}
        if audit_type == AuditLogEventType.CHANNEL_PROPERTY_CHANGED:
            expected["property"] = prop
        row = RealmAuditLog.objects.filter(modified_stream=target, event_type=audit_type).latest(
            "id"
        )
        assert row.extra_data == expected and row.acting_user_id == actor.id, (
            row.extra_data,
            expected,
        )
        events.assert_empty()

    def ready(target: Stream) -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request(
                "DELETE", member.host, FORM, f"/api/v1/streams/{target.id}/icon"
            )[0]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def reject_form_only_csrf(target: Stream, upstream: str) -> None:
        headers = dict(member.web)
        csrf_token = headers.pop("X-CSRFToken")
        before = counters[member.id].sample()
        response, peer = proxy.observe(
            "PATCH",
            member.host,
            {**headers, **FORM},
            f"/json/streams/{target.id}",
            body=urlencode({"folder_id": str(folder.id), "csrfmiddlewaretoken": csrf_token}),
        )
        assert (response[0], peer) == (403, upstream)
        assert counters[member.id].sample().arrival == before.arrival
        target.refresh_from_db()
        assert target.folder_id is None
        activity.assert_empty()
        events.assert_empty()

    def attachment_fixture(target: Stream) -> tuple[Attachment, ArchivedAttachment]:
        fields = dict(
            realm=realm,
            sender=member.user,
            recipient_id=target.recipient_id,
            is_channel_message=True,
            subject="Archive proof",
            content="Example",
            rendered_content="<p>Example</p>",
            rendered_content_version=1,
            sending_client=client,
            date_sent=now(),
        )
        message = Message.objects.create(**fields)
        archive = ArchiveTransaction.objects.create(realm=realm, type=ArchiveTransaction.MANUAL)
        archives.append(archive)
        archived_message = ArchivedMessage.objects.create(
            id=message.id, archive_transaction=archive, **fields
        )
        attachments = dict(
            owner=member.user,
            realm=realm,
            file_name="fixture.txt",
            content_type="text/plain",
            size=5,
            is_realm_public=True,
            is_web_public=True,
        )
        live = Attachment.objects.create(
            path_id=f"{realm.id}/stage-three-channel/{message.id}.txt", **attachments
        )
        saved = ArchivedAttachment.objects.create(id=live.id, path_id=live.path_id, **attachments)
        live.messages.add(message)
        saved.messages.add(archived_message)
        return live, saved

    def replay(target: Stream, upstream: str, fallback: str) -> float:
        folder_type = AuditLogEventType.CHANNEL_FOLDER_CHANGED
        reject_form_only_csrf(target, upstream)
        timings = [request(target, "PATCH", upstream, fields={"folder_id": str(folder.id)})]
        update(target, member, "folder_id", None, folder.id, audit_type=folder_type)
        target.refresh_from_db()
        assert target.folder_id == folder.id
        timings.append(request(target, "PATCH", upstream, web=True, fields={"folder_id": "null"}))
        update(target, member, "folder_id", folder.id, None, audit_type=folder_type)
        target.refresh_from_db()
        assert target.folder_id is None
        request(
            target, "PATCH", fallback, fields={"default_push_notifications": "true"}, status=400
        )
        events.assert_empty()
        timings.append(
            request(
                target,
                "PATCH",
                upstream,
                actor=admin,
                fields={"default_push_notifications": "true"},
            )
        )
        update(target, admin, "default_push_notifications", False, True)
        target.refresh_from_db()
        assert target.default_push_notifications
        request(
            target, "PATCH", upstream, actor=admin, fields={"default_push_notifications": "true"}
        )
        events.assert_empty()
        timings.append(
            request(
                target,
                "PATCH",
                upstream,
                web=True,
                actor=admin,
                fields={"topics_policy": "disable_empty_topic"},
            )
        )
        update(target, admin, "topics_policy", 1, 3, label="disable_empty_topic")
        target.refresh_from_db()
        assert target.topics_policy == 3
        raw_description = "Plain **description**.\nSecond line."
        description = raw_description.replace("\n", " ")
        rendered = render_stream_description(description, realm, acting_user=member.user)
        timings.append(
            request(target, "PATCH", upstream, web=True, fields={"description": raw_description})
        )
        update(target, member, "description", "", description, rendered=rendered)
        target.refresh_from_db()
        assert (target.description, target.rendered_description) == (description, rendered)
        old = uuid4()
        target.icon_key = old
        target.save(update_fields=["icon_key"])
        request(target, "DELETE", upstream, icon=True)
        update(target, member, "icon_key", str(old), None)
        target.refresh_from_db()
        assert target.icon_key is None
        request(target, "DELETE", upstream, icon=True, web=True)
        events.assert_empty()
        address = ChannelEmailAddress.objects.create(
            realm=realm, channel=target, creator=member.user, sender=member.user
        )
        live, saved = attachment_fixture(target)
        request(target, "DELETE", upstream, web=True)
        target.refresh_from_db()
        address.refresh_from_db()
        live.refresh_from_db()
        saved.refresh_from_db()
        assert target.deactivated and address.deactivated
        assert live.is_realm_public is None and saved.is_realm_public is None
        assert live.is_web_public is (None if target.is_web_public else True)
        assert saved.is_web_public is (None if target.is_web_public else True)
        expect(
            target,
            {
                "op": "update",
                "stream_id": target.id,
                "name": target.name,
                "property": "is_archived",
                "value": True,
            },
        )
        expect(
            target,
            {
                "op": "delete",
                "streams": [{"stream_id": target.id}],
                "stream_ids": [target.id],
                "for_archiving": True,
            },
        )
        assert (
            RealmAuditLog.objects.get(
                modified_stream=target, event_type=AuditLogEventType.CHANNEL_DEACTIVATED
            ).acting_user_id
            == member.id
        )
        request(target, "DELETE", fallback, icon=True, status=400)
        request(target, "DELETE", fallback, web=True, status=400)
        events.assert_empty()
        live.delete()
        saved.delete()
        return median(timings[1:])

    try:
        linkifiers.delete()
        realm.send_channel_events_messages = False
        realm.save(update_fields=["send_channel_events_messages"])
        reference = channel("Stage three mutations reference", web_public=True)
        actual = channel("Stage three mutations rust", web_public=True)
        private = channel("Stage three mutations private", private=True)
        ready(reference)
        django_ms = replay(reference, proxy.django_address, proxy.django_address)
        reference_replies, replies = replies, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes(ROUTES, port, upstreams_per_route=2)
            ready(actual)
            rust_ms = replay(actual, upstream, f"{upstream} : {proxy.django_address}")
            assert replies == reference_replies
            request(private, "PATCH", upstream, fields={"folder_id": str(folder.id)})
            update(
                private,
                member,
                "folder_id",
                None,
                folder.id,
                audit_type=AuditLogEventType.CHANNEL_FOLDER_CHANGED,
            )
        for route in ROUTES:
            proxy.disable_route(route)
        ready(private)
        request(private, "DELETE", proxy.django_address)
        expect(
            private,
            {
                "op": "update",
                "stream_id": private.id,
                "name": private.name,
                "property": "is_archived",
                "value": True,
            },
        )
        expect(
            private,
            {
                "op": "delete",
                "streams": [{"stream_id": private.id}],
                "stream_ids": [private.id],
                "for_archiving": True,
            },
        )
        for id, counter in counters.items():
            counter.verify_total(charges[id])
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} channel mutation TLS requests, {activity.count} quota charges and activities, {events.count} ordered stream events and audit records"
        )
        print(f"Median channel metadata update: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        for archive in archives:
            archive.delete()
        for target in channels:
            manager = target.can_administer_channel_group_id
            recipient = target.recipient_id
            Message.objects.filter(realm_id=target.realm_id, recipient_id=recipient).delete()
            RealmAuditLog.objects.filter(modified_stream=target).delete()
            target.delete()
            Recipient.objects.filter(id=recipient).delete()
            UserGroup.objects.filter(id=manager).delete()
        folder.delete()
        RealmFilter.objects.bulk_create(original_linkifiers)
        realm.send_channel_events_messages = normal
        realm.save(update_fields=["send_channel_events_messages"])

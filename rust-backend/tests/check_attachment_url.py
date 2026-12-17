# ruff: noqa: INP001
"""Verify native mobile attachment URLs with Django's token verifier."""

from __future__ import annotations

import json
from statistics import median
from time import perf_counter, time
from typing import TYPE_CHECKING

from check_draft_workflow import Actor, Events
from django.utils.timezone import now
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

if TYPE_CHECKING:
    from zerver.models import Attachment, Stream

CONFIG = "ZULIP_RUST_ATTACHMENT_URLS"
MAP = "attachment-url-map.conf"
ROUTES = "attachment-url-routes.conf"


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.lib.streams import create_stream_if_needed
    from zerver.lib.user_groups import get_system_user_group_by_name
    from zerver.models import (
        Attachment,
        Message,
        RealmAuditLog,
        Recipient,
        Subscription,
        UserGroup,
        UserMessage,
    )
    from zerver.models.clients import get_client
    from zerver.models.groups import SystemGroups
    from zerver.models.recipients import (
        get_direct_message_group,
        get_or_create_direct_message_group,
    )
    from zerver.views.upload import get_file_path_id_from_token

    realm = member.user.realm
    client = get_client("website")
    nobody = get_system_user_group_by_name(SystemGroups.NOBODY, realm.id)
    files: list[Attachment] = []
    channels: list[Stream] = []
    message_ids: list[int] = []
    errors: list[bytes] = []
    user_ids = [member.id, admin.id]
    existing_dm = get_direct_message_group(user_ids)
    dm_recipient = get_or_create_direct_message_group(user_ids).recipient_id

    def upload(name: str, *, channel: Stream | None = None, dm: bool = False) -> Attachment:
        item = Attachment.objects.create(
            realm=realm,
            owner=admin.user,
            file_name=name,
            path_id=f"{realm.id}/stage-three-attachment-url/{name}",
            size=5,
            content_type="text/plain",
            is_realm_public=None,
        )
        files.append(item)
        if channel is not None or dm:
            message = Message.objects.create(
                realm=realm,
                sender=admin.user,
                recipient_id=(channel.recipient_id if channel else dm_recipient),
                is_channel_message=channel is not None,
                subject="Attachment URL fixture" if channel else "\x07",
                content="Attachment URL fixture",
                rendered_content="<p>Attachment URL fixture</p>",
                rendered_content_version=1,
                sending_client=client,
                date_sent=now(),
            )
            message_ids.append(message.id)
            item.messages.add(message)
            if dm:
                UserMessage.objects.create(user_profile=member.user, message=message, flags=0)
        return item

    def channel(name: str, *, private: bool = False) -> Stream:
        item, created = create_stream_if_needed(
            realm,
            name,
            acting_user=admin.user,
            invite_only=private,
            history_public_to_subscribers=not private,
            can_subscribe_group=nobody,
            can_add_subscribers_group=nobody,
        )
        assert created
        channels.append(item)
        return item

    def ready(item: Attachment) -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            status = proxy.request("GET", member.host, {}, f"/api/v1/user_uploads/{item.path_id}")[
                0
            ]
            consecutive = consecutive + 1 if status == 401 else 0
            return consecutive == 3

        wait_until(serving, timeout=30)

    def request(
        item: Attachment,
        upstream: str,
        *,
        actor: Actor = member,
        web: bool = False,
        status: int = 200,
        basic_on_web: bool = False,
        method: str = "GET",
    ) -> float:
        base = "/json" if web else "/api/v1"
        path = f"{base}/user_uploads/{item.path_id}?client=website&extra=1"
        headers = actor.web if web and not basic_on_web else actor.basic
        counter = counters[actor.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(method, actor.host, headers, path)
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, path)
        assert counter.sample().arrival == before.arrival is None
        assert response[2]["X-RateLimit-Limit"] is None
        activity.expect(
            user_id=actor.id,
            client_id=client.id,
            query="serve_file_url_backend",
            since=since,
            label=path,
        )
        if method == "HEAD":
            assert response[1] == b""
        elif status == 200:
            body = json.loads(response[1])
            url = body.pop("url")
            assert body == {"result": "success", "msg": ""}, body
            prefix, token, filename = url.rsplit("/", 2)
            assert prefix == "/user_uploads/temporary" and filename == item.file_name
            assert get_file_path_id_from_token(token) == item.path_id
        else:
            errors.append(response[1])
        return elapsed

    try:
        public = channel("Stage three attachment URL public")
        private = channel("Stage three attachment URL private", private=True)
        Subscription.objects.create(
            user_profile=admin.user, recipient_id=private.recipient_id, is_user_active=True
        )
        owner = upload("owner.txt")
        public_file = upload("public.txt", channel=public)
        private_file = upload("private.txt", channel=private)
        dm_file = upload("dm.txt", dm=True)

        def replay(upstream: str, fallback: str) -> float:
            Attachment.objects.filter(id__in=[item.id for item in files]).update(
                is_realm_public=None
            )
            samples = [
                request(owner, upstream, actor=admin),
                request(public_file, upstream, web=True),
            ]
            request(public_file, upstream, method="HEAD")
            request(public_file, upstream, web=True, basic_on_web=True)
            samples.append(request(dm_file, upstream))
            request(private_file, fallback, web=True, status=403)
            request(owner, fallback, status=403)
            for item in files:
                item.refresh_from_db()
                assert item.is_realm_public is (item.id == public_file.id)
            samples.extend(request(public_file, upstream) for _ in range(5))
            return median(samples[1:])

        ready(owner)
        django_ms = replay(proxy.django_address, proxy.django_address)
        reference, errors = errors, []
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(owner)
            rust_ms = replay(upstream, f"{upstream} : {proxy.django_address}")
            assert errors == reference
        proxy.disable_route(ROUTES)
        ready(owner)
        request(dm_file, proxy.django_address, web=True)
        assert all(counter.sample().arrival is None for counter in counters.values())
        activity.assert_empty()
        events.assert_empty()
        print(
            f"{proxy.requests} temporary attachment URL TLS requests, {activity.count} activity records with unchanged Redis quota"
        )
        print(f"Median attachment URL: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms")
    finally:
        Attachment.objects.filter(id__in=[item.id for item in files]).delete()
        Message.objects.filter(id__in=message_ids).delete()
        if existing_dm is None:
            Recipient.objects.filter(id=dm_recipient).delete()
        for item in channels:
            recipient = item.recipient_id
            manager = item.can_administer_channel_group_id
            RealmAuditLog.objects.filter(modified_stream=item).delete()
            item.delete()
            Recipient.objects.filter(id=recipient).delete()
            UserGroup.objects.filter(id=manager).delete()

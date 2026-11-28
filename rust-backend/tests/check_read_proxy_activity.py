# ruff: noqa: INP001
"""Verify ordinary read activity delivery on a disposable local RabbitMQ broker."""

from __future__ import annotations

import argparse
import json
import os
import socket
import tempfile
import time
from base64 import b64encode
from contextlib import ExitStack, nullcontext
from dataclasses import dataclass
from pathlib import Path
from urllib.parse import urlencode

import django
from django.conf import settings
from read_activity_fixture import (
    ActivityObserver,
    private_activity_broker,
    rust_activity_environment,
)
from read_proxy_fixture import (
    ReadCase,
    private_read_proxy,
    validate_fixture,
    validate_local_root,
    verify_private_database,
)
from read_quota_fixture import LIMIT, QuotaCounter, private_redis, rust_quota_environment

from zerver.lib.test_rust_http import rust_http_service

ROOT = Path(__file__).resolve().parents[2]
MAPS = (
    "attachments-map.conf",
    "saved-snippets-map.conf",
    "saved-snippets-web-map.conf",
    "scheduled-messages-map.conf",
    "realm-domains-map.conf",
    "linkifiers-map.conf",
    "profile-fields-map.conf",
    "channel-folders-map.conf",
)
ROUTE_GROUPS = (
    (1, ("saved-snippets-routes.conf", "saved-snippets-web-routes.conf")),
    (
        2,
        (
            "scheduled-messages-routes.conf",
            "realm-domains-routes.conf",
            "linkifiers-routes.conf",
            "profile-fields-routes.conf",
            "channel-folders-routes.conf",
            "attachments-routes.conf",
        ),
    ),
)
PATHS = (
    ("/saved_snippets", "get_saved_snippets"),
    ("/scheduled_messages", "fetch_scheduled_messages"),
    ("/realm/domains", "list_realm_domains"),
    ("/realm/linkifiers", "list_linkifiers"),
    ("/realm/profile_fields", "list_realm_custom_profile_fields"),
    ("/channel_folders", "get_channel_folders"),
    ("/attachments", "list_by_user"),
    (
        "/channel_folders?include_archived=false&z=1&include_archived=true&a=1",
        "get_channel_folders",
    ),
)


@dataclass(frozen=True)
class ActivityCase(ReadCase):
    user_id: int
    client_id: int
    query: str


def pilot(args: argparse.Namespace, directory: Path, cleanup: ExitStack) -> None:
    from django.contrib.sessions.backends.db import SessionStore

    from zerver.models import (
        Attachment,
        ChannelFolder,
        CustomProfileField,
        NamedUserGroup,
        Realm,
        RealmEmoji,
        RealmFilter,
        UserProfile,
    )
    from zerver.models.clients import get_client

    member = UserProfile.objects.get(realm__string_id="zulip", delivery_email="hamlet@zulip.com")
    maps: tuple[str, ...] = MAPS
    route_groups: tuple[tuple[int, tuple[str, ...]], ...] = ROUTE_GROUPS
    paths: tuple[tuple[str, str], ...] = PATHS
    group_pilot: dict[str, str] = {}
    expected_channel_id: int | None = None
    expected_user_status: dict[str, str] = {}
    if args.realm_emoji:
        maps = ("realm-emoji-map.conf",)
        route_groups = ((2, ("realm-emoji-routes.conf",)),)
        paths = (("/realm/emoji", "list_emoji"),)
    elif args.reminders:
        maps = ("reminders-map.conf",)
        route_groups = ((2, ("reminders-routes.conf",)),)
        paths = (("/reminders", "fetch_reminders"),)
    elif args.user_groups:
        maps = ("user-groups-map.conf",)
        route_groups = ((2, ("user-groups-routes.conf",)),)
        paths = (("/user_groups", "get_user_groups"),)
        group_pilot = {"ZULIP_RUST_USER_GROUP_READ_PILOT": "1"}
    elif args.user_group_details:
        group_id = NamedUserGroup.objects.get(realm=member.realm, name="Detail root").id
        maps = ("user-group-details-map.conf",)
        route_groups = ((2, ("user-group-details-routes.conf",)),)
        paths = (
            (f"/user_groups/{group_id}/members", "get_user_group_members"),
            (f"/user_groups/{group_id}/subgroups", "get_subgroups_of_user_group"),
        )
        group_pilot = {"ZULIP_RUST_USER_GROUP_DETAIL_READ_PILOT": "1"}
    elif args.user_group_membership:
        group_id = NamedUserGroup.objects.get(realm=member.realm, name="Detail root").id
        maps = ("user-group-membership-map.conf",)
        route_groups = ((2, ("user-group-membership-routes.conf",)),)
        paths = ((f"/user_groups/{group_id}/members/{member.id}", "get_is_user_group_member"),)
        group_pilot = {"ZULIP_RUST_USER_GROUP_MEMBERSHIP_READ_PILOT": "1"}
    elif args.channel_id:
        from zerver.lib.streams import create_stream_if_needed

        channel_name = "Pilot lookup Café"
        channel, created = create_stream_if_needed(member.realm, channel_name)
        if created:
            cleanup.callback(channel.delete)
        expected_channel_id = channel.id
        maps = ("channel-id-map.conf",)
        route_groups = ((2, ("channel-id-routes.conf",)),)
        query = urlencode({"stream": channel_name})
        paths = ((f"/get_stream_id?{query}", "json_get_stream_id"),)
        group_pilot = {"ZULIP_RUST_CHANNEL_ID_READ_PILOT": "1"}
    elif args.read_receipts:
        from check_read_receipts import seed_accounting_message

        message = seed_accounting_message(member)
        maps = ("read-receipts-map.conf",)
        route_groups = ((2, ("read-receipts-routes.conf",)),)
        paths = ((f"/messages/{message.id}/read_receipts", "read_receipts"),)
        group_pilot = {"ZULIP_RUST_READ_RECEIPTS_READ_PILOT": "1"}
    elif args.export_consents:
        maps = ("export-consents-map.conf",)
        route_groups = ((2, ("export-consents-routes.conf",)),)
        paths = (("/export/realm/consents", "get_users_export_consents"),)
        group_pilot = {"ZULIP_RUST_EXPORT_CONSENTS_READ_PILOT": "1"}
    elif args.channel_list:
        maps = ("channel-list-map.conf",)
        route_groups = ((2, ("channel-list-routes.conf",)),)
        paths = (("/streams", "get_streams_backend"),)
        group_pilot = {"ZULIP_RUST_CHANNEL_LIST_READ_PILOT": "1"}
    elif args.channel_details:
        from zerver.models import Stream

        stream_id = Stream.objects.get(realm=member.realm, name="Pilot subscription status").id
        maps = ("channel-details-map.conf",)
        route_groups = ((2, ("channel-details-routes.conf",)),)
        paths = ((f"/streams/{stream_id}", "get_stream_backend"),)
        group_pilot = {"ZULIP_RUST_CHANNEL_DETAILS_READ_PILOT": "1"}
    elif args.channel_members:
        from zerver.models import Stream

        stream_id = Stream.objects.get(realm=member.realm, name="Pilot subscription status").id
        maps = ("channel-members-map.conf",)
        route_groups = ((2, ("channel-members-routes.conf",)),)
        paths = ((f"/streams/{stream_id}/members", "get_subscribers_backend"),)
        group_pilot = {"ZULIP_RUST_CHANNEL_MEMBERS_READ_PILOT": "1"}
    elif args.subscribed_channels:
        maps = ("subscribed-channels-map.conf",)
        route_groups = ((2, ("subscribed-channels-routes.conf",)),)
        paths = ((f"/users/{member.id}/channels", "get_subscribed_channels_backend"),)
        group_pilot = {"ZULIP_RUST_SUBSCRIBED_CHANNELS_READ_PILOT": "1"}
    elif args.subscription_status:
        from zerver.models import Stream

        stream_id = Stream.objects.get(realm=member.realm, name="Pilot subscription status").id
        maps = ("subscription-status-map.conf",)
        route_groups = ((2, ("subscription-status-routes.conf",)),)
        paths = ((f"/users/{member.id}/subscriptions/{stream_id}", "get_subscription_backend"),)
        group_pilot = {"ZULIP_RUST_SUBSCRIPTION_STATUS_READ_PILOT": "1"}
    elif args.user_status:
        from django.utils.timezone import now

        from zerver.models import UserStatus

        expected_user_status = {
            "status_text": "در حال آزمایش ☀",
            "emoji_name": "car",
            "emoji_code": "1f697",
        }
        status = UserStatus.objects.create(
            user_profile=member,
            client=get_client("website"),
            timestamp=now(),
            **expected_user_status,
        )
        cleanup.callback(status.delete)
        maps = ("user-status-map.conf",)
        route_groups = ((2, ("user-status-routes.conf",)),)
        paths = ((f"/users/{member.id}/status", "get_status_backend"),)
        group_pilot = {"ZULIP_RUST_USER_STATUS_READ_PILOT": "1"}
    elif args.channel_topics:
        from check_channel_topics import LOWERCASE, PUBLIC

        from zerver.management.commands.export_rust_alert_word_cache import (
            lowercase_tables,
            publish_json,
        )
        from zerver.models import Stream

        stream_id = Stream.objects.get(realm=member.realm, name=PUBLIC).id
        maps = ("channel-topics-map.conf",)
        route_groups = ((1, ("channel-topics-routes.conf",)),)
        paths = ((f"/users/me/{stream_id}/topics", "get_topics_backend"),)
        lowercase = directory / "python-lowercase.json"
        publish_json(lowercase, lowercase_tables())
        group_pilot = {LOWERCASE: str(lowercase)}

    expected_linkifiers: list[dict[str, object]] | None = None
    if ("/realm/linkifiers", "list_linkifiers") in paths:
        # Insert in the opposite order to the intended display. The web and API
        # responses must both preserve order, Unicode, and alternative templates.
        later = RealmFilter.objects.create(
            realm=member.realm,
            pattern="PILOT-LAST",
            url_template="https://links.example.test/last",
            order=912,
        )
        cleanup.callback(later.delete)
        earlier = RealmFilter.objects.create(
            realm=member.realm,
            pattern=r"پیگیری-(?P<id>[0-9]+)",
            url_template="https://links.example.test/issues/{id}",
            order=906,
            example_input="پیگیری-21",
            reverse_template="پیگیری-{id}",
            alternative_url_templates=["https://another.example.test/{id}"],
        )
        cleanup.callback(earlier.delete)
        fields = (
            "pattern",
            "url_template",
            "id",
            "example_input",
            "reverse_template",
            "alternative_url_templates",
        )
        expected_linkifiers = list(
            RealmFilter.objects.filter(realm=member.realm).order_by("order").values(*fields)
        )
        assert [
            row["id"] for row in expected_linkifiers if row["id"] in (earlier.id, later.id)
        ] == [earlier.id, later.id]

    expected_profile_fields: list[dict[str, object]] | None = None
    if ("/realm/profile_fields", "list_realm_custom_profile_fields") in paths:
        later_field = CustomProfileField.objects.create(
            realm=member.realm,
            name="Pilot time zone",
            field_type=CustomProfileField.SHORT_TEXT,
            order=912,
            editable_by_user=False,
        )
        cleanup.callback(later_field.delete)
        earlier_field = CustomProfileField.objects.create(
            realm=member.realm,
            name="تیم آزمایشی",
            hint="نمونهٔ محلی",
            field_type=CustomProfileField.SHORT_TEXT,
            order=906,
            required=True,
            display_in_profile_summary=True,
            use_for_user_matching=True,
        )
        cleanup.callback(earlier_field.delete)
        expected_profile_fields = [
            dict(row.as_dict())
            for row in CustomProfileField.objects.filter(realm=member.realm).order_by("order")
        ]
        seeded_ids = (earlier_field.id, later_field.id)
        assert [row["id"] for row in expected_profile_fields if row["id"] in seeded_ids] == list(
            seeded_ids
        )

    folder_ids: tuple[int, int, int] | None = None
    if ("/channel_folders", "get_channel_folders") in paths:
        other_realm = Realm.objects.exclude(id=member.realm_id).order_by("id").first()
        assert other_realm is not None
        archived_folder = ChannelFolder.objects.create(
            realm=member.realm, name="Archived pilot folder", order=-901, is_archived=True
        )
        cleanup.callback(archived_folder.delete)
        active_folder = ChannelFolder.objects.create(
            realm=member.realm,
            name="پوشهٔ آزمایشی",
            description="**Pilot folder**",
            rendered_description="<p><strong>Pilot folder</strong></p>",
            creator=member,
            order=-902,
        )
        cleanup.callback(active_folder.delete)
        other_folder = ChannelFolder.objects.create(
            realm=other_realm, name="Other realm pilot folder", order=-900
        )
        cleanup.callback(other_folder.delete)
        folder_ids = (active_folder.id, archived_folder.id, other_folder.id)

    def with_client(path: str, client: str) -> str:
        separator = "&" if "?" in path else "?"
        return f"{path}{separator}client={client}"

    other_members = UserProfile.objects.filter(
        realm=member.realm, role=UserProfile.ROLE_MEMBER, is_bot=False, is_active=True
    ).exclude(id=member.id)
    browser_user = next(user for user in other_members if user.id % 2 != member.id % 2)
    readiness_user = other_members.exclude(id=browser_user.id).first()
    assert readiness_user is not None and member.realm.host == "zulip.testserver"
    expected_attachments: dict[int, tuple[int, str]] = {}
    if ("/attachments", "list_by_user") in paths:
        for owner, name in ((member, "نمونهٔ پیوست.txt"), (browser_user, "browser-pilot.txt")):
            attachment = Attachment.objects.create(
                owner=owner,
                realm=owner.realm,
                file_name=name,
                path_id=f"{owner.realm_id}/local-proxy-fixture/{name}",
                size=91,
            )
            cleanup.callback(attachment.delete)
            expected_attachments[owner.id] = (attachment.id, name)
    expected_emoji: dict[str, dict[str, object]] = {}
    pending_emoji_id: str | None = None
    if ("/realm/emoji", "list_emoji") in paths:
        # Only synthetic metadata is stored; this read never fetches the images.
        filename_prefix = f"/user_avatars/{member.realm_id}/emoji/images/"
        group_pilot["ZULIP_RUST_EMOJI_URL_BASE"] = "/user_avatars/"
        for name, filename, animated, deactivated in (
            ("pilot-static", "pilot-static.png", False, False),
            ("pilot-animated", "نمونه.متحرک.gif", True, False),
            ("pilot-deactivated", "pilot-deactivated.png", False, True),
            ("pilot-pending", None, False, False),
        ):
            emoji = RealmEmoji.objects.create(
                realm=member.realm,
                author=member,
                name=name,
                file_name=filename,
                is_animated=animated,
                deactivated=deactivated,
            )
            cleanup.callback(emoji.delete)
            emoji_id = str(emoji.id)
            if filename is None:
                pending_emoji_id = emoji_id
                continue
            expected_emoji[emoji_id] = {
                "id": emoji_id,
                "name": name,
                "author_id": member.id,
                "deactivated": deactivated,
                "source_url": filename_prefix + filename,
                "still_url": (
                    filename_prefix + "still/" + filename.rsplit(".", 1)[0] + ".png"
                    if animated
                    else None
                ),
            }
    expected_reminders: dict[int, list[dict[str, object]]] = {}
    if args.reminders:
        from check_scheduled_messages_read_proxy import seed_reminder_cards

        expected_reminders = seed_reminder_cards(member, (browser_user,), cleanup)
    if args.export_consents:
        # Only these three disposable fixture identities need admin rights.
        UserProfile.objects.filter(id__in=(member.id, browser_user.id, readiness_user.id)).update(
            role=UserProfile.ROLE_REALM_ADMINISTRATOR
        )

    def basic(user: UserProfile) -> dict[str, str]:
        token = b64encode(f"{user.delivery_email}:{user.api_key}".encode()).decode()
        return {"Authorization": f"Basic {token}"}

    session = SessionStore()
    session.update(
        {
            "_auth_user_id": str(browser_user.id),
            "_auth_user_backend": "zproject.backends.DevAuthBackend",
            "_auth_user_hash": browser_user.get_session_auth_hash(),
        }
    )
    session.create()
    cleanup.callback(session.delete)
    assert session.session_key is not None
    cookie = {"Cookie": f"{settings.SESSION_COOKIE_NAME}={session.session_key}"}
    mobile_id, website_id = get_client("ZulipMobile").id, get_client("website").id
    surfaces = (
        ("/api/v1", member, basic(member), "ZulipMobile", mobile_id),
        ("/api/v1", browser_user, basic(browser_user), "website", website_id)
        if args.channel_topics
        else ("/json", browser_user, cookie, "website", website_id),
    )
    cases = [
        ActivityCase(
            f"{method} {prefix}{path}",
            method,
            member.realm.host,
            credentials,
            prefix + with_client(path, client),
            200,
            user.id,
            client_id,
            query,
        )
        for path, query in paths
        for prefix, user, credentials, client, client_id in surfaces
        for method in ("GET", "HEAD")
    ]
    readiness = [
        ActivityCase(
            f"readiness {path}",
            "HEAD",
            member.realm.host,
            basic(readiness_user),
            "/api/v1" + with_client(path, "ZulipMobile"),
            200,
            readiness_user.id,
            mobile_id,
            query,
        )
        for path, query in paths
    ]

    measured_users = (member, browser_user)
    assert all(user.rate_limits == "" for user in (*measured_users, readiness_user))
    assert all(
        3 * sum(case.user_id == user.id for case in cases) < LIMIT // 2 for user in measured_users
    )
    redis_service = (
        private_redis(directory, args.redis_server)
        if args.redis_server is not None
        else nullcontext()
    )

    with (
        redis_service as quota_fixture,
        private_activity_broker(directory / "rabbit", args.rabbitmq_server, args.epmd) as (
            broker,
            activity_channel,
        ),
        private_read_proxy(
            ROOT,
            directory,
            args.nginx,
            args.uwsgi,
            args.venv,
            maps,
            openssl_bin=args.openssl,
            activity=broker,
            quota=quota_fixture[1] if quota_fixture is not None else None,
        ) as proxy,
    ):
        counters: dict[int, QuotaCounter] = {}
        redis_environment: dict[str, str] = {}
        if quota_fixture is not None:
            db, quota = quota_fixture
            redis_environment = rust_quota_environment(quota)
            counters = {user.id: QuotaCounter(db, quota, user.id) for user in measured_users}
        baseline: dict[str, object] = {}
        activity = ActivityObserver(activity_channel, broker.shards)

        def read(case: ActivityCase) -> tuple[int, str]:
            counter = counters.get(case.user_id)
            before = counter.sample() if counter is not None else None
            start = int(time.time())
            response, peer = proxy.observe(case.method, case.host, case.headers, case.path)
            if response[0] != case.status:
                return response[0], peer
            if counter is not None:
                assert before is not None
                counter.record_allowed(before, response, case.label)
            if case.method == "HEAD":
                assert response[1] == b"", case.label
            else:
                document = json.loads(response[1])
                if case.query == "list_realm_domains":
                    document["domains"].sort(key=lambda row: row["domain"])
                elif case.query == "get_users_export_consents":
                    document["export_consents"].sort(key=lambda row: row["user_id"])
                elif case.query == "get_subscribers_backend":
                    document["subscribers"].sort()
                elif case.query == "get_subscribed_channels_backend":
                    document["subscribed_channel_ids"].sort()
                elif case.query == "get_user_group_members":
                    document["members"].sort()
                elif case.query == "get_subgroups_of_user_group":
                    document["subgroups"].sort()
                if case.query == "list_linkifiers":
                    assert expected_linkifiers is not None
                    assert document["linkifiers"] == expected_linkifiers, case.label
                if case.query == "list_realm_custom_profile_fields":
                    assert expected_profile_fields is not None
                    assert document["custom_fields"] == expected_profile_fields, case.label
                if case.query == "get_channel_folders":
                    assert folder_ids is not None
                    active_id, archived_id, other_id = folder_ids
                    folders = document["channel_folders"]
                    assert [row["order"] for row in folders] == sorted(
                        row["order"] for row in folders
                    ), case.label
                    seed_rows = [row for row in folders if row["id"] in folder_ids]
                    if "include_archived=true" in case.path:
                        assert [row["id"] for row in seed_rows] == [
                            active_id,
                            archived_id,
                        ], case.label
                        assert seed_rows[1]["creator_id"] is None and seed_rows[1]["is_archived"]
                        assert document["ignored_parameters_unsupported"] == ["a", "z"]
                    else:
                        assert [row["id"] for row in seed_rows] == [active_id], case.label
                    assert all(row["id"] != other_id for row in folders)
                    assert seed_rows[0]["name"] == "پوشهٔ آزمایشی"
                    assert (
                        seed_rows[0]["rendered_description"]
                        == "<p><strong>Pilot folder</strong></p>"
                    )
                    assert seed_rows[0]["creator_id"] == member.id
                if case.query == "list_by_user":
                    own_id, own_name = expected_attachments[case.user_id]
                    rows = document["attachments"]
                    local_seed_ids = {
                        attachment_id for attachment_id, _ in expected_attachments.values()
                    }
                    assert [
                        (row["id"], row["name"]) for row in rows if row["id"] in local_seed_ids
                    ] == [(own_id, own_name)], case.label
                    rows.sort(key=lambda row: row["id"])
                    for row in rows:
                        row["message_ids"].sort()
                if case.query == "json_get_stream_id":
                    assert expected_channel_id is not None, case.label
                    assert document["stream_id"] == expected_channel_id, case.label
                if case.query == "get_status_backend":
                    assert expected_user_status, case.label
                    assert {
                        field: document["status"][field] for field in expected_user_status
                    } == expected_user_status, case.label
                if case.query == "list_emoji":
                    response_emoji = document["emoji"]
                    assert pending_emoji_id not in response_emoji, case.label
                    assert {
                        emoji_id: response_emoji[emoji_id] for emoji_id in expected_emoji
                    } == expected_emoji, case.label
                if case.query == "fetch_reminders":
                    assert document["reminders"] == expected_reminders[case.user_id], case.label
                assert document == baseline.setdefault(case.path, document), (case.label, "body")
            activity.expect(
                user_id=case.user_id,
                client_id=case.client_id,
                query=case.query,
                since=start,
                label=case.label,
            )
            return response[0], peer

        def wait_for_target(target: str) -> None:
            consecutive = 0
            latest: list[tuple[int, str]] = []
            for _ in range(6):
                try:
                    latest = [read(case) for case in readiness]
                except (ConnectionError, FileNotFoundError):
                    consecutive = 0
                else:
                    if all(status == 200 and peer == target for status, peer in latest):
                        consecutive += 1
                        if consecutive >= 2:
                            return
                    else:
                        consecutive = 0
                time.sleep(0.35)
            raise RuntimeError(f"private route did not become ready: {latest}")

        def check_phase(upstream: str, label: str) -> None:
            for case in cases:
                assert read(case) == (case.status, upstream), (label, case.label)
            activity.assert_empty()
            evidence = "one activity on its expected shard"
            if counters:
                evidence += " and one Redis charge"
            print(f"{label}: {len(cases)} reads, {evidence} each.", flush=True)

        wait_for_target(proxy.django_address)
        proxy.assert_untrusted_tls_rejected(member.realm.host, f"/api/v1{paths[0][0]}")
        check_phase(proxy.django_address, "Django default")
        secret = directory / "synthetic-secret"
        secret.write_text(settings.SECRET_KEY)
        secret.chmod(0o600)
        with rust_http_service(
            {
                "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(secret),
                "ZULIP_RUST_DJANGO_AUTH_BACKENDS": json.dumps(settings.AUTHENTICATION_BACKENDS),
                "ZULIP_RUST_SESSION_COOKIE_NAME": settings.SESSION_COOKIE_NAME,
                "ZULIP_RUST_CSRF_COOKIE_NAME": settings.CSRF_COOKIE_NAME,
                "ZULIP_RUST_CLIENT_IP_SOURCE": "proxy",
                **rust_activity_environment(broker),
                **redis_environment,
                **group_pilot,
            }
        ) as rust_port:
            rust_address = f"127.0.0.1:{rust_port}"
            for count, routes in route_groups:
                proxy.enable_routes(routes, rust_port, upstreams_per_route=count)
            wait_for_target(rust_address)
            check_phase(rust_address, "Rust opt-in")

        if counters:
            # The read include still points to Rust, but the process has
            # stopped. A normal request should not reach another backend.
            before = {user_id: counter.sample().arrival for user_id, counter in counters.items()}
            for user in measured_users:
                case = next(
                    case for case in cases if case.user_id == user.id and case.method == "GET"
                )
                failed, peer = proxy.observe(case.method, case.host, case.headers, case.path)
                assert peer == rust_address and failed[0] == 502, case.label
                assert json.loads(failed[1]) == json.loads(proxy.error_body())
            after = {user_id: counter.sample().arrival for user_id, counter in counters.items()}
            assert after == before, "Rust-down probes charged quota"
            activity.assert_empty()
            print(
                "2 normal Rust-down reads returned 502 without quota or activity changes.",
                flush=True,
            )

        for _, routes in route_groups:
            for route in routes:
                proxy.disable_route(route)
        wait_for_target(proxy.django_address)
        check_phase(proxy.django_address, "Django restored")
        for user_id, counter in counters.items():
            counter.verify_total(3 * sum(case.user_id == user_id for case in cases))
        label = " and both quota buckets" if counters else ""
        print(
            f"Verified {3 * len(cases)} ordinary reads across both activity shards{label}.",
            flush=True,
        )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", type=Path, required=True)
    parser.add_argument("--nginx", type=Path, required=True)
    parser.add_argument(
        "--openssl", type=Path, help="enable private loopback TLS with this OpenSSL"
    )
    parser.add_argument("--rabbitmq-server", type=Path, required=True)
    parser.add_argument("--epmd", type=Path, required=True)
    parser.add_argument("--redis-server", type=Path, help="also verify shared Redis accounting")
    group_modes = parser.add_mutually_exclusive_group()
    group_modes.add_argument(
        "--realm-emoji", action="store_true", help="rehearse packaged custom emoji reads"
    )
    group_modes.add_argument(
        "--reminders", action="store_true", help="rehearse authenticated reminder reads"
    )
    group_modes.add_argument(
        "--user-groups", action="store_true", help="rehearse only the user-group list pilot"
    )
    group_modes.add_argument(
        "--user-group-details",
        action="store_true",
        help="rehearse only membership and subgroup reads",
    )
    group_modes.add_argument(
        "--user-group-membership", action="store_true", help="rehearse one user's group membership"
    )
    group_modes.add_argument(
        "--channel-id", action="store_true", help="rehearse channel lookup by name"
    )
    group_modes.add_argument(
        "--channel-topics", action="store_true", help="rehearse authenticated API topic history"
    )
    group_modes.add_argument(
        "--user-status", action="store_true", help="rehearse authenticated user status reads"
    )
    group_modes.add_argument(
        "--subscription-status",
        action="store_true",
        help="rehearse one user/channel subscription read",
    )
    group_modes.add_argument(
        "--subscribed-channels",
        action="store_true",
        help="rehearse the visible subscribed channel list",
    )
    group_modes.add_argument(
        "--channel-members", action="store_true", help="rehearse one authenticated channel roster"
    )
    group_modes.add_argument(
        "--channel-details", action="store_true", help="rehearse authenticated channel details"
    )
    group_modes.add_argument(
        "--read-receipts", action="store_true", help="rehearse message read receipts"
    )
    group_modes.add_argument(
        "--channel-list", action="store_true", help="rehearse authenticated channel listings"
    )
    group_modes.add_argument(
        "--export-consents", action="store_true", help="rehearse administrator export-consent reads"
    )
    parser.add_argument("--uwsgi", type=Path, required=True)
    parser.add_argument("--venv", type=Path, required=True)
    args = parser.parse_args()
    if (
        args.reminders
        or args.user_groups
        or args.user_group_details
        or args.user_group_membership
        or args.channel_id
        or args.channel_topics
        or args.user_status
        or args.subscription_status
        or args.subscribed_channels
        or args.channel_members
        or args.channel_details
        or args.channel_list
        or args.read_receipts
        or args.export_consents
        or args.realm_emoji
    ) and (args.redis_server is None or args.openssl is None):
        parser.error("selected pilot requires --redis-server and --openssl")
    if args.redis_server is not None and args.openssl is None:
        parser.error("the combined quota and activity gate requires --openssl")
    root = args.fixture_root.resolve(strict=True)
    validate_local_root(root)
    if (
        args.reminders
        or args.user_groups
        or args.user_group_details
        or args.user_group_membership
        or args.channel_id
        or args.channel_topics
        or args.user_status
        or args.subscription_status
        or args.subscribed_channels
        or args.channel_members
        or args.channel_details
        or args.channel_list
        or args.read_receipts
        or args.export_consents
        or args.realm_emoji
    ) and socket.if_nameindex() != [(1, "lo")]:
        raise RuntimeError("the selected pilot requires a private loopback-only network namespace")
    if any(name.startswith("ZULIP_RUST_") and name != "ZULIP_RUST_HTTP_BIN" for name in os.environ):
        raise RuntimeError("use a scrubbed environment with only ZULIP_RUST_HTTP_BIN configured")
    validate_fixture(root)
    django.setup()
    verify_private_database()
    with tempfile.TemporaryDirectory(prefix="net.", dir=root) as directory, ExitStack() as cleanup:
        pilot(args, Path(directory), cleanup)


if __name__ == "__main__":
    main()

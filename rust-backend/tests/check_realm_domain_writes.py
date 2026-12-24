# ruff: noqa: INP001
"""Rehearse domain mutation, realm-wide events and rollback over private TLS."""

from __future__ import annotations

import argparse
import json
import os
import socket
import tempfile
from collections.abc import Callable, Mapping
from contextlib import ExitStack
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

import django
from check_draft_workflow import Actor, Events, actor
from check_scheduled_message_workflow import shared_cache
from django.conf import settings
from read_activity_fixture import (
    ActivityObserver,
    private_activity_broker,
    rust_activity_environment,
)
from read_proxy_fixture import (
    PrivateReadProxy,
    private_read_proxy,
    validate_fixture,
    validate_local_root,
    verify_private_database,
    wait_until,
)
from read_quota_fixture import QuotaCounter, private_redis, rust_quota_environment

from zerver.lib.partial import partial
from zerver.lib.test_rust_http import rust_http_service

ROOT = Path(__file__).resolve().parents[2]
API = "/api/v1/realm/domains"
WEB = "/json/realm/domains"
MAP = "realm-domains-write-map.conf"
ROUTES = "realm-domains-routes.conf"
QUERY = "?client=website&extra=1"
DOMAIN = "stage3-fixture.example"


def exercise(
    proxy: PrivateReadProxy,
    owner: Actor,
    admin: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:
    from zerver.models import RealmAuditLog, RealmDomain, UserProfile
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.realms import get_realm_domains

    client = get_client("website")
    realm = owner.user.realm
    recipients = set(
        UserProfile.objects.filter(realm=realm, is_active=True).values_list("id", flat=True)
    )
    saved = RealmDomain.objects.filter(realm=realm)
    audit_types = {
        "POST": AuditLogEventType.REALM_DOMAIN_ADDED,
        "PATCH": AuditLogEventType.REALM_DOMAIN_CHANGED,
        "DELETE": AuditLogEventType.REALM_DOMAIN_REMOVED,
    }
    audit = RealmAuditLog.objects.filter(
        realm=realm, acting_user=owner.user, event_type__in=audit_types.values()
    )
    original_restriction = realm.emails_restricted_to_domains
    first_audit_id = audit.order_by("-id").values_list("id", flat=True).first() or 0
    written = audit.filter(id__gt=first_audit_id)
    audit_ids: list[int] = []

    def request(
        method: str,
        path: str,
        upstream: str,
        *,
        fields: dict[str, str] | None = None,
        status: int = 200,
        person: Actor = owner,
    ) -> tuple[dict[str, object], float]:
        headers = person.basic if path.startswith("/api/") else person.web
        counter = counters[person.id]
        before = counter.sample()
        since = int(time())
        start = perf_counter()
        response, peer = proxy.observe(
            method,
            person.host,
            {**headers, "Content-Type": "application/x-www-form-urlencoded"},
            path + QUERY,
            body=urlencode(fields or {}),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], peer) == (status, upstream), (response[0], peer, response[1])
        counter.record_allowed(before, response, path, status=status)
        activity.expect(
            user_id=person.id,
            client_id=client.id,
            query={
                "POST": "create_realm_domain",
                "PATCH": "patch_realm_domain",
                "DELETE": "delete_realm_domain",
            }[method],
            since=since,
            label=path,
        )
        return json.loads(response[1]), elapsed

    def update(method: str, alias: str, domain: str, allow: bool, upstream: str) -> float:
        path = alias if method == "POST" else f"{alias}/{domain}"
        fields = {"allow_subdomains": json.dumps(allow)} if method != "DELETE" else {}
        if method == "POST":
            fields["domain"] = f" {domain.upper()} "
        reply, elapsed = request(method, path, upstream, fields=fields)
        result: dict[str, object] = {
            "result": "success",
            "msg": "",
            "ignored_parameters_unsupported": ["extra"],
        }
        if method == "DELETE":
            assert not saved.filter(domain=domain).exists()
        else:
            entry = saved.get(domain=domain)
            assert entry.allow_subdomains is allow
            if method == "POST":
                result["new_domain"] = [entry.id, domain]
        assert reply == result
        op, audit_key = {
            "POST": ("add", "added_domain"),
            "PATCH": ("change", "changed_domain"),
            "DELETE": ("remove", "removed_domain"),
        }[method]
        changed = {"domain": domain, "allow_subdomains": allow}
        row = written.latest("id")
        audit_ids.append(row.id)
        assert row.event_type == audit_types[method] and not row.backfilled
        assert row.extra_data == {
            "realm_domains": get_realm_domains(realm),
            audit_key: changed,
        }
        notice = events.next()
        users = notice["users"]
        assert isinstance(users, list) and set(users) == recipients
        expected = {"domain": domain} if method == "DELETE" else {"realm_domain": changed}
        assert notice["event"] == {"type": "realm_domains", "op": op, **expected}
        events.count += 1
        events.assert_empty()
        return elapsed

    def replay(upstream: str, fallback: str) -> tuple[list[dict[str, object]], float]:
        update("POST", API, DOMAIN, True, upstream)
        duplicate, _ = request(
            "POST",
            WEB,
            upstream,
            fields={"domain": DOMAIN, "allow_subdomains": "false"},
            status=400,
        )
        update("PATCH", WEB, DOMAIN, False, upstream)
        missing_patch, _ = request(
            "PATCH",
            f"{API}/missing-{DOMAIN}",
            upstream,
            fields={"allow_subdomains": "true"},
            status=400,
        )
        update("DELETE", API, DOMAIN, False, upstream)
        missing_delete, _ = request("DELETE", f"{WEB}/{DOMAIN}", upstream, status=400)
        invalid, _ = request(
            "POST",
            API,
            fallback,
            fields={"domain": "..invalid", "allow_subdomains": "false"},
            status=400,
        )
        denied, _ = request(
            "POST",
            WEB,
            upstream,
            fields={"domain": DOMAIN, "allow_subdomains": "true"},
            status=400,
            person=admin,
        )
        events.assert_empty()
        durations = []
        for index in range(6):
            domain = f"bench-{index}.{DOMAIN}"
            durations.append(update("POST", API, domain, False, upstream))
            update("DELETE", WEB, domain, False, upstream)
        return [duplicate, missing_patch, missing_delete, invalid, denied], median(durations[2:])

    def set_restriction(value: bool) -> None:
        realm.emails_restricted_to_domains = value
        realm.save(update_fields=["emails_restricted_to_domains"])

    def ready(upstream: str) -> None:
        def unauthenticated() -> bool:
            response, peer = proxy.observe(
                "POST",
                owner.host,
                {"Content-Type": "application/x-www-form-urlencoded"},
                API,
                body=urlencode({"domain": DOMAIN, "allow_subdomains": "false"}),
            )
            return (response[0], peer) == (401, upstream)

        wait_until(unauthenticated, timeout=30)

    assert not saved.filter(domain__endswith=DOMAIN).exists()
    try:
        set_restriction(False)
        ready(proxy.django_address)
        expected, django_ms = replay(proxy.django_address, proxy.django_address)
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            fallback = f"{upstream} : {proxy.django_address}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            actual, rust_ms = replay(upstream, fallback)
            assert actual == expected

            update("POST", WEB, DOMAIN, False, upstream)
            assert saved.exclude(domain=DOMAIN).exists()
            set_restriction(True)
            update("DELETE", WEB, DOMAIN, False, fallback)
            set_restriction(False)

        before = counters[owner.id].sample()
        assert proxy.request("POST", owner.host, owner.basic, API)[0] == 502
        assert counters[owner.id].sample().arrival == before.arrival
        proxy.disable_route(ROUTES)
        stable = 0

        def restored() -> bool:
            nonlocal stable
            if all(proxy.request("POST", owner.host, {}, path)[0] == 401 for path in (API, WEB)):
                stable += 1
            else:
                stable = 0
            return stable >= 3

        wait_until(restored, timeout=30)
        update("POST", API, DOMAIN, False, proxy.django_address)
        update("DELETE", WEB, DOMAIN, False, proxy.django_address)
        activity.assert_empty()
        counters[owner.id].verify_total(42)
        counters[admin.id].verify_total(2)
        assert len(audit_ids) == len(set(audit_ids)) == events.count == 34
        print(
            f"{proxy.requests} realm domain TLS requests, {activity.count} quota charges and activities, {events.count} realm events"
        )
        print(
            f"Median domain POST over four warmed samples: Django {django_ms:.2f} ms, Rust {rust_ms:.2f} ms"
        )
    finally:
        saved.filter(domain__endswith=DOMAIN).delete()
        written.filter(id__in=audit_ids).delete()
        set_restriction(original_restriction)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture-root", type=Path, required=True)
    additional = parser.add_mutually_exclusive_group()
    additional.add_argument("--playgrounds", action="store_true", help="replay playground writes")
    additional.add_argument("--linkifiers", action="store_true", help="replay linkifier writes")
    additional.add_argument("--statuses", action="store_true", help="replay status writes")
    additional.add_argument("--folders", action="store_true", help="replay channel folder writes")
    additional.add_argument("--render", action="store_true", help="replay message previews")
    additional.add_argument("--history", action="store_true", help="replay message history")
    additional.add_argument(
        "--read-message", action="store_true", help="replay single message reads"
    )
    additional.add_argument("--bots", action="store_true", help="replay bot reads")
    additional.add_argument("--bot-create", action="store_true", help="replay generic bot creation")
    additional.add_argument(
        "--profile-fields", action="store_true", help="replay profile field writes"
    )
    additional.add_argument("--presence", action="store_true", help="replay presence updates")
    additional.add_argument(
        "--profile-data", action="store_true", help="replay profile data writes"
    )
    additional.add_argument("--typing", action="store_true", help="replay typing notifications")
    additional.add_argument("--emoji", action="store_true", help="replay realm emoji deactivation")
    additional.add_argument(
        "--subscription-settings", action="store_true", help="replay subscription setting writes"
    )
    additional.add_argument(
        "--invitations", action="store_true", help="replay invitation revocation"
    )
    additional.add_argument(
        "--message-flags", action="store_true", help="replay message flag writes"
    )
    additional.add_argument(
        "--message-read", action="store_true", help="replay mark-as-read writes"
    )
    additional.add_argument(
        "--message-read-all", action="store_true", help="replay marking all messages read"
    )
    additional.add_argument(
        "--user-settings", action="store_true", help="replay user settings writes"
    )
    for tool in (
        "nginx",
        "uwsgi",
        "venv",
        "openssl",
        "rabbitmq-server",
        "epmd",
        "redis-server",
        "memcached",
    ):
        parser.add_argument(f"--{tool}", type=Path, required=True)
    additional.add_argument("--muted-users", action="store_true", help="replay user mute writes")
    additional.add_argument(
        "--default-channels", action="store_true", help="replay default channel writes"
    )
    additional.add_argument(
        "--message-interactions", action="store_true", help="replay reactions and submessages"
    )
    additional.add_argument(
        "--narrow-matches", action="store_true", help="replay message narrow matches"
    )
    additional.add_argument("--message-fetch", action="store_true", help="replay message pages")
    additional.add_argument(
        "--flag-narrow", action="store_true", help="replay flag updates in a message narrow"
    )
    additional.add_argument("--welcome-message", action="store_true")
    additional.add_argument("--message-report", action="store_true")
    additional.add_argument("--user-create", action="store_true")
    additional.add_argument("--onboarding-write", action="store_true")
    additional.add_argument("--zcommand", action="store_true")
    additional.add_argument("--invite-create", action="store_true")
    additional.add_argument("--video-call-create", action="store_true")
    additional.add_argument("--oauth-video-call", action="store_true")
    additional.add_argument("--dev-user-list", action="store_true")
    additional.add_argument("--api-jwt", action="store_true")
    additional.add_argument("--password-api-key", action="store_true")
    additional.add_argument("--session-api-key", action="store_true")
    additional.add_argument("--dev-api-key", action="store_true")
    additional.add_argument("--push-test", action="store_true")
    additional.add_argument("--push-e2ee-test", action="store_true")
    additional.add_argument("--remote-push-registration", action="store_true")
    additional.add_argument("--event-register", action="store_true")
    additional.add_argument("--realm-deactivate", action="store_true")
    additional.add_argument(
        "--message-sends", "--send-self", action="store_true", help="replay immediate message sends"
    )
    additional.add_argument(
        "--channel-email", action="store_true", help="replay channel email addresses"
    )
    additional.add_argument(
        "--realm-user-defaults", action="store_true", help="replay organization user defaults"
    )
    additional.add_argument("--devices", action="store_true", help="replay client device writes")
    additional.add_argument(
        "--group-metadata", action="store_true", help="replay user group metadata writes"
    )
    additional.add_argument(
        "--multiuse-invites", action="store_true", help="replay reusable invitation link creation"
    )
    additional.add_argument(
        "--push-tokens", action="store_true", help="replay local mobile push token writes"
    )
    additional.add_argument(
        "--group-membership", action="store_true", help="replay user group membership writes"
    )
    additional.add_argument(
        "--push-registration", action="store_true", help="replay encrypted push registration writes"
    )
    additional.add_argument(
        "--message-edits", action="store_true", help="replay direct message edits"
    )
    additional.add_argument(
        "--group-create", action="store_true", help="replay user group creation"
    )
    additional.add_argument(
        "--group-deactivate", action="store_true", help="replay user group deactivation"
    )
    additional.add_argument(
        "--group-subgroups", action="store_true", help="replay user subgroup updates"
    )
    additional.add_argument(
        "--api-key-writes", action="store_true", help="replay account and bot API key rotation"
    )
    additional.add_argument(
        "--message-delete", action="store_true", help="replay reversible message deletion"
    )
    additional.add_argument("--topic-delete", action="store_true", help="replay topic deletion")
    additional.add_argument(
        "--own-subscription-writes", action="store_true", help="replay joining and leaving channels"
    )
    additional.add_argument("--channel-create", action="store_true", help="replay channel creation")
    additional.add_argument(
        "--channel-mutations",
        action="store_true",
        help="replay channel metadata updates and archive",
    )
    additional.add_argument(
        "--attachment-urls", action="store_true", help="replay temporary attachment URLs"
    )
    additional.add_argument(
        "--realm-export-requests", action="store_true", help="replay requests for a realm export"
    )
    additional.add_argument(
        "--thumbnail-status", action="store_true", help="replay thumbnail readiness"
    )
    additional.add_argument(
        "--realm-export-delete", action="store_true", help="replay local realm export deletion"
    )
    additional.add_argument(
        "--attachment-delete", action="store_true", help="replay local attachment deletion"
    )
    additional.add_argument(
        "--attachment-upload", action="store_true", help="replay ordinary local uploads"
    )
    additional.add_argument(
        "--realm-asset-upload",
        action="store_true",
        help="replay PNG organization icon and logo uploads",
    )
    additional.add_argument(
        "--realm-asset-writes", action="store_true", help="replay realm icon and logo resets"
    )
    additional.add_argument(
        "--user-name-writes", action="store_true", help="replay user name updates"
    )
    additional.add_argument(
        "--bigbluebutton-link", action="store_true", help="replay BigBlueButton links"
    )
    additional.add_argument(
        "--user-deactivate", action="store_true", help="replay account deactivation"
    )
    additional.add_argument(
        "--user-reactivate", action="store_true", help="replay human account reactivation"
    )
    additional.add_argument(
        "--invite-resend", action="store_true", help="replay email invitation resends"
    )
    additional.add_argument(
        "--bot-settings-write", action="store_true", help="replay bot settings writes"
    )
    additional.add_argument(
        "--realm-settings-write", action="store_true", help="replay realm settings writes"
    )
    additional.add_argument(
        "--realm-emoji-upload", action="store_true", help="replay local custom PNG emoji"
    )
    additional.add_argument(
        "--channel-icon-upload", action="store_true", help="replay local channel PNG uploads"
    )
    additional.add_argument(
        "--avatar-upload", action="store_true", help="replay local PNG avatar uploads"
    )
    additional.add_argument("--avatar-reset", action="store_true", help="replay own avatar resets")
    args = parser.parse_args()
    root = args.fixture_root.resolve(strict=True)
    validate_local_root(root)
    if socket.if_nameindex() != [(1, "lo")]:
        raise RuntimeError("the fixture requires private loopback networking")
    if any(name.startswith("ZULIP_RUST_") and name != "ZULIP_RUST_HTTP_BIN" for name in os.environ):
        raise RuntimeError("use a scrubbed environment with only ZULIP_RUST_HTTP_BIN configured")
    validate_fixture(root)
    django.setup()
    verify_private_database()
    from zerver.models import UserProfile

    if (
        args.playgrounds
        or args.linkifiers
        or args.statuses
        or args.folders
        or args.render
        or args.history
        or args.read_message
        or args.bots
        or args.profile_fields
        or args.presence
        or args.profile_data
        or args.typing
        or args.emoji
        or args.subscription_settings
        or args.invitations
        or args.message_flags
        or args.message_read
        or args.message_read_all
        or args.user_settings
        or args.zcommand
        or args.muted_users
        or args.default_channels
        or args.message_interactions
        or args.narrow_matches
        or args.message_fetch
        or args.flag_narrow
        or args.message_sends
        or args.welcome_message
        or args.onboarding_write
        or args.channel_email
        or args.realm_user_defaults
        or args.devices
        or args.group_metadata
        or args.multiuse_invites
        or args.push_tokens
        or args.group_membership
        or args.push_registration
        or args.message_edits
        or args.message_delete
        or args.topic_delete
        or args.group_create
        or args.group_deactivate
        or args.group_subgroups
        or args.api_key_writes
        or args.own_subscription_writes
        or args.channel_create
        or args.channel_mutations
        or args.attachment_urls
        or args.attachment_delete
        or args.attachment_upload
        or args.realm_asset_writes
        or args.user_name_writes
        or args.user_create
        or args.bot_create
        or args.bigbluebutton_link
        or args.video_call_create
        or args.oauth_video_call
        or args.dev_user_list
        or args.api_jwt
        or args.push_test
        or args.push_e2ee_test
        or args.event_register
        or args.user_deactivate
        or args.user_reactivate
        or args.invite_resend
        or args.invite_create
        or args.bot_settings_write
        or args.realm_settings_write
        or args.channel_icon_upload
        or args.realm_asset_upload
        or args.realm_emoji_upload
        or args.avatar_upload
        or args.avatar_reset
        or args.thumbnail_status
    ):
        primary = UserProfile.objects.get(realm__string_id="zulip", delivery_email="iago@zulip.com")
        secondary = UserProfile.objects.get(realm=primary.realm, delivery_email="hamlet@zulip.com")
        assert primary.is_realm_admin and not secondary.is_realm_admin
    else:
        primary = UserProfile.objects.get(
            realm__string_id="zulip", delivery_email="desdemona@zulip.com"
        )
        secondary = UserProfile.objects.get(realm=primary.realm, delivery_email="iago@zulip.com")
        assert primary.is_realm_owner and secondary.is_realm_admin and not secondary.is_realm_owner

    typing_channel_limit = None
    email_gateway_pattern = None
    push_registration_shards = None
    cache_environment: Callable[[Path], dict[str, str]] | None = None
    check: (
        Callable[
            [
                PrivateReadProxy,
                Actor,
                Actor,
                Events,
                ActivityObserver,
                dict[int, QuotaCounter],
                dict[str, str],
            ],
            None,
        ]
        | None
    ) = None
    if args.playgrounds:
        from check_realm_playground_writes import MAP as PLAYGROUNDS_MAP
        from check_realm_playground_writes import exercise as exercise_playgrounds

        flag, routes_map, check = (
            "ZULIP_RUST_REALM_PLAYGROUND_WRITES",
            PLAYGROUNDS_MAP,
            exercise_playgrounds,
        )
    elif args.linkifiers:
        from check_realm_linkifier_writes import CACHE_FLAG, cache_environment
        from check_realm_linkifier_writes import MAP as LINKIFIERS_MAP
        from check_realm_linkifier_writes import exercise as exercise_linkifiers

        flag, routes_map, check = CACHE_FLAG, LINKIFIERS_MAP, exercise_linkifiers
    elif args.statuses:
        from check_user_status_writes import MAP as STATUS_MAP
        from check_user_status_writes import exercise as exercise_statuses

        flag, routes_map, check = "ZULIP_RUST_USER_STATUS_WRITES", STATUS_MAP, exercise_statuses
    elif args.folders:
        from check_channel_folder_writes import MAP as FOLDERS_MAP
        from check_channel_folder_writes import exercise as exercise_folders

        flag, routes_map, check = "ZULIP_RUST_CHANNEL_FOLDER_WRITES", FOLDERS_MAP, exercise_folders
    elif args.render:
        from check_message_render import MAP as RENDER_MAP
        from check_message_render import exercise as exercise_render

        flag, routes_map, check = "ZULIP_RUST_MESSAGE_RENDER", RENDER_MAP, exercise_render
    elif args.read_message:
        from check_read_message import MAP as MESSAGE_READ_MAP
        from check_read_message import exercise as exercise_read_message

        flag, routes_map, check = (
            "ZULIP_RUST_MESSAGE_READ_ONE",
            MESSAGE_READ_MAP,
            exercise_read_message,
        )
    elif args.history:
        from check_message_history import MAP as HISTORY_MAP
        from check_message_history import exercise as exercise_history

        flag, routes_map, check = "ZULIP_RUST_MESSAGE_HISTORY", HISTORY_MAP, exercise_history
    elif args.bots:
        from check_bot_reads import MAP as BOTS_MAP
        from check_bot_reads import exercise as exercise_bots

        flag, routes_map, check = "ZULIP_RUST_BOT_READS", BOTS_MAP, exercise_bots
    elif args.bot_create:
        from check_bot_create import CONFIG
        from check_bot_create import MAP as BOT_CREATE_MAP
        from check_bot_create import bot_creation_environment as cache_environment
        from check_bot_create import exercise as exercise_bot_create

        flag, routes_map, check = CONFIG, BOT_CREATE_MAP, exercise_bot_create
    elif args.profile_fields:
        from check_profile_field_writes import MAP as PROFILE_FIELDS_MAP
        from check_profile_field_writes import exercise as exercise_profile_fields

        flag, routes_map, check = (
            "ZULIP_RUST_PROFILE_FIELD_WRITES",
            PROFILE_FIELDS_MAP,
            exercise_profile_fields,
        )
    elif args.presence:
        from check_presence_pings import MAP as PRESENCE_MAP
        from check_presence_pings import exercise as exercise_presence

        flag, routes_map, check = (
            "ZULIP_RUST_PRESENCE_WRITE_CONFIG",
            PRESENCE_MAP,
            exercise_presence,
        )
    elif args.profile_data:
        from check_profile_data_writes import MAP as PROFILE_DATA_MAP
        from check_profile_data_writes import exercise as exercise_profile_data

        flag, routes_map, check = (
            "ZULIP_RUST_PROFILE_DATA_WRITES",
            PROFILE_DATA_MAP,
            exercise_profile_data,
        )
    elif args.typing:
        from check_typing_writes import CHANNEL_LIMIT
        from check_typing_writes import MAP as TYPING_MAP
        from check_typing_writes import exercise as exercise_typing

        typing_channel_limit = CHANNEL_LIMIT
        flag, routes_map, check = "ZULIP_RUST_TYPING_CHANNEL_LIMIT", TYPING_MAP, exercise_typing
    elif args.emoji:
        from check_realm_emoji_writes import CACHE_FLAG, cache_environment
        from check_realm_emoji_writes import MAP as EMOJI_MAP
        from check_realm_emoji_writes import exercise as exercise_emoji

        flag, routes_map, check = CACHE_FLAG, EMOJI_MAP, exercise_emoji
    elif args.subscription_settings:
        from check_subscription_writes import MAP as SUBSCRIPTION_MAP
        from check_subscription_writes import exercise as exercise_subscriptions

        flag, routes_map, check = (
            "ZULIP_RUST_SUBSCRIPTION_WRITES",
            SUBSCRIPTION_MAP,
            exercise_subscriptions,
        )
    elif args.invitations:
        from check_invitation_writes import MAP as INVITATIONS_MAP
        from check_invitation_writes import exercise as exercise_invitations

        flag, routes_map, check = (
            "ZULIP_RUST_INVITATION_WRITES",
            INVITATIONS_MAP,
            exercise_invitations,
        )
    elif args.message_flags:
        from check_message_flag_writes import MAP as MESSAGE_FLAGS_MAP
        from check_message_flag_writes import exercise as exercise_message_flags

        flag, routes_map, check = (
            "ZULIP_RUST_MESSAGE_FLAG_WRITES",
            MESSAGE_FLAGS_MAP,
            exercise_message_flags,
        )
    elif args.message_read:
        from check_message_read_writes import MAP as MESSAGE_READ_MAP
        from check_message_read_writes import exercise as exercise_message_read

        flag, routes_map, check = (
            "ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS",
            MESSAGE_READ_MAP,
            exercise_message_read,
        )
    elif args.message_read_all:
        from check_message_read_all import MAP as MESSAGE_READ_ALL_MAP
        from check_message_read_all import exercise as exercise_message_read_all

        flag, routes_map, check = (
            "ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS",
            MESSAGE_READ_ALL_MAP,
            exercise_message_read_all,
        )
    elif args.push_registration:
        from check_push_registration_write import CONFIG, SHARDS
        from check_push_registration_write import MAP as PUSH_REGISTRATION_MAP
        from check_push_registration_write import exercise as exercise_push_registration

        flag, routes_map, check = CONFIG, PUSH_REGISTRATION_MAP, exercise_push_registration
        push_registration_shards = SHARDS
    elif args.push_tokens:
        from check_push_token_writes import CONFIG
        from check_push_token_writes import MAP as LOCAL_PUSH_TOKEN_MAP
        from check_push_token_writes import exercise as exercise_push_token_writes

        flag, routes_map, check = CONFIG, LOCAL_PUSH_TOKEN_MAP, exercise_push_token_writes
    elif args.multiuse_invites:
        from check_multiuse_invite_write import CONFIG
        from check_multiuse_invite_write import MAP as MULTIUSE_INVITE_MAP
        from check_multiuse_invite_write import exercise as exercise_multiuse_invite
        from check_multiuse_invite_write import policy_environment as cache_environment

        flag, routes_map, check = CONFIG, MULTIUSE_INVITE_MAP, exercise_multiuse_invite
    elif args.api_key_writes:
        from check_api_key_write import CONFIG, cache_environment
        from check_api_key_write import MAP as API_KEY_MAP
        from check_api_key_write import exercise as exercise_api_key_writes

        flag, routes_map, check = CONFIG, API_KEY_MAP, exercise_api_key_writes
    elif args.group_subgroups:
        from check_group_subgroups_write import CONFIG
        from check_group_subgroups_write import MAP as GROUP_SUBGROUPS_MAP
        from check_group_subgroups_write import exercise as exercise_group_subgroups

        flag, routes_map, check = CONFIG, GROUP_SUBGROUPS_MAP, exercise_group_subgroups
    elif args.group_deactivate:
        from check_group_deactivate_write import CONFIG
        from check_group_deactivate_write import MAP as GROUP_DEACTIVATE_MAP
        from check_group_deactivate_write import exercise as exercise_group_deactivation

        flag, routes_map, check = CONFIG, GROUP_DEACTIVATE_MAP, exercise_group_deactivation
    elif args.group_create:
        from check_group_create_write import CONFIG
        from check_group_create_write import MAP as GROUP_CREATE_MAP
        from check_group_create_write import exercise as exercise_group_creation

        flag, routes_map, check = CONFIG, GROUP_CREATE_MAP, exercise_group_creation
    elif args.group_membership:
        from check_group_membership import CONFIG
        from check_group_membership import MAP as GROUP_MEMBERSHIP_MAP
        from check_group_membership import exercise as exercise_group_membership

        flag, routes_map, check = CONFIG, GROUP_MEMBERSHIP_MAP, exercise_group_membership
    elif args.group_metadata:
        from check_group_metadata import CONFIG
        from check_group_metadata import MAP as GROUP_METADATA_MAP
        from check_group_metadata import exercise as exercise_group_metadata

        flag, routes_map, check = CONFIG, GROUP_METADATA_MAP, exercise_group_metadata
    elif args.devices:
        from check_device_writes import CONFIG
        from check_device_writes import MAP as DEVICE_WRITE_MAP
        from check_device_writes import exercise as exercise_device_writes

        flag, routes_map, check = CONFIG, DEVICE_WRITE_MAP, exercise_device_writes
    elif args.realm_user_defaults:
        from check_realm_user_defaults import CONFIG
        from check_realm_user_defaults import MAP as REALM_USER_DEFAULTS_MAP
        from check_realm_user_defaults import exercise as exercise_realm_user_defaults

        flag, routes_map, check = CONFIG, REALM_USER_DEFAULTS_MAP, exercise_realm_user_defaults
    elif args.channel_email:
        from check_channel_email import CONFIG, EMAIL_PATTERN
        from check_channel_email import MAP as CHANNEL_EMAIL_MAP
        from check_channel_email import email_environment as cache_environment
        from check_channel_email import exercise as exercise_channel_email

        flag, routes_map, check = CONFIG, CHANNEL_EMAIL_MAP, exercise_channel_email
        email_gateway_pattern = EMAIL_PATTERN
    elif args.realm_export_delete:
        from check_realm_export_delete import CONFIG
        from check_realm_export_delete import MAP as REALM_EXPORT_DELETE_MAP
        from check_realm_export_delete import exercise as exercise_realm_export_delete
        from check_realm_export_delete import export_delete_environment as cache_environment

        flag, routes_map, check = CONFIG, REALM_EXPORT_DELETE_MAP, exercise_realm_export_delete
    elif args.realm_export_requests:
        from check_realm_export_write import CONFIG
        from check_realm_export_write import MAP as REALM_EXPORT_WRITE_MAP
        from check_realm_export_write import exercise as exercise_realm_export
        from check_realm_export_write import export_environment as cache_environment

        flag, routes_map, check = CONFIG, REALM_EXPORT_WRITE_MAP, exercise_realm_export
    elif args.thumbnail_status:
        from check_thumbnail_status_http import CONFIG
        from check_thumbnail_status_http import MAP as THUMBNAIL_STATUS_MAP
        from check_thumbnail_status_http import exercise as exercise_thumbnail_status
        from check_thumbnail_status_http import thumbnail_environment as cache_environment

        flag, routes_map, check = CONFIG, THUMBNAIL_STATUS_MAP, exercise_thumbnail_status
    elif args.user_name_writes:
        from check_user_name_write import CONFIG
        from check_user_name_write import MAP as USER_NAME_WRITE_MAP
        from check_user_name_write import exercise as exercise_user_name_writes
        from check_user_name_write import name_environment as cache_environment

        flag, routes_map, check = CONFIG, USER_NAME_WRITE_MAP, exercise_user_name_writes
    elif args.realm_emoji_upload:
        from check_realm_emoji_upload import CONFIG
        from check_realm_emoji_upload import MAP as REALM_EMOJI_UPLOAD_MAP
        from check_realm_emoji_upload import exercise as exercise_realm_emoji_upload
        from check_realm_emoji_upload import upload_environment as cache_environment

        flag, routes_map, check = CONFIG, REALM_EMOJI_UPLOAD_MAP, exercise_realm_emoji_upload
    elif args.channel_icon_upload:
        from check_channel_icon_upload import CONFIG
        from check_channel_icon_upload import MAP as CHANNEL_ICON_UPLOAD_MAP
        from check_channel_icon_upload import exercise as exercise_channel_icon_upload
        from check_channel_icon_upload import icon_environment as cache_environment

        flag, routes_map, check = CONFIG, CHANNEL_ICON_UPLOAD_MAP, exercise_channel_icon_upload
    elif args.avatar_upload:
        from check_avatar_upload import CONFIG
        from check_avatar_upload import MAP as AVATAR_UPLOAD_MAP
        from check_avatar_upload import avatar_environment as cache_environment
        from check_avatar_upload import exercise as exercise_avatar_upload

        flag, routes_map, check = CONFIG, AVATAR_UPLOAD_MAP, exercise_avatar_upload
    elif args.avatar_reset:
        from check_avatar_reset import CONFIG
        from check_avatar_reset import MAP as AVATAR_RESET_MAP
        from check_avatar_reset import avatar_reset_environment as cache_environment
        from check_avatar_reset import exercise as exercise_avatar_reset

        flag, routes_map, check = CONFIG, AVATAR_RESET_MAP, exercise_avatar_reset
    elif args.bigbluebutton_link:
        from check_bigbluebutton_link import CONFIG
        from check_bigbluebutton_link import MAP as BIGBLUEBUTTON_MAP
        from check_bigbluebutton_link import exercise as exercise_bigbluebutton

        flag, routes_map, check = CONFIG, BIGBLUEBUTTON_MAP, exercise_bigbluebutton
    elif args.realm_deactivate:
        from check_realm_deactivate import CONFIG as REALM_DEACTIVATE_CONFIG
        from check_realm_deactivate import MAP as REALM_DEACTIVATE_MAP
        from check_realm_deactivate import deactivate_environment as cache_environment
        from check_realm_deactivate import exercise as exercise_realm_deactivate

        flag, routes_map, check = (
            REALM_DEACTIVATE_CONFIG,
            REALM_DEACTIVATE_MAP,
            exercise_realm_deactivate,
        )
    elif args.user_deactivate:
        from check_user_deactivate import CONFIG
        from check_user_deactivate import MAP as USER_DEACTIVATE_MAP
        from check_user_deactivate import deactivate_environment as cache_environment
        from check_user_deactivate import exercise as exercise_user_deactivate

        flag, routes_map, check = CONFIG, USER_DEACTIVATE_MAP, exercise_user_deactivate
    elif args.user_reactivate:
        from check_user_reactivate import CONFIG
        from check_user_reactivate import MAP as USER_REACTIVATE_MAP
        from check_user_reactivate import exercise as exercise_user_reactivate
        from check_user_reactivate import reactivate_environment as cache_environment

        flag, routes_map, check = CONFIG, USER_REACTIVATE_MAP, exercise_user_reactivate
    elif args.event_register:
        from check_event_register import CONFIG as REGISTER_CONFIG
        from check_event_register import MAP as REGISTER_MAP

        flag, routes_map = REGISTER_CONFIG, REGISTER_MAP
    elif args.push_e2ee_test:
        from check_push_e2ee_test import CONFIG as PUSH_E2EE_CONFIG
        from check_push_e2ee_test import MAP as PUSH_E2EE_MAP

        flag, routes_map = PUSH_E2EE_CONFIG, PUSH_E2EE_MAP
    elif args.push_test:
        from check_push_test import CONFIG as PUSH_TEST_CONFIG
        from check_push_test import MAP as PUSH_TEST_MAP

        flag, routes_map = PUSH_TEST_CONFIG, PUSH_TEST_MAP
    elif args.api_jwt:
        from check_api_jwt import CONFIG as API_JWT_CONFIG
        from check_api_jwt import MAP as API_JWT_MAP
        from check_api_jwt import exercise as exercise_api_jwt
        from check_api_jwt import jwt_environment as cache_environment

        flag, routes_map, check = API_JWT_CONFIG, API_JWT_MAP, exercise_api_jwt
    elif args.dev_user_list:
        from check_dev_user_list import CONFIG as DEV_USER_LIST_CONFIG
        from check_dev_user_list import MAP as DEV_USER_LIST_MAP
        from check_dev_user_list import directory_environment as cache_environment
        from check_dev_user_list import exercise as exercise_dev_user_list

        flag, routes_map, check = DEV_USER_LIST_CONFIG, DEV_USER_LIST_MAP, exercise_dev_user_list
    elif args.oauth_video_call:
        from check_oauth_video_call import CONFIG as OAUTH_VIDEO_CONFIG
        from check_oauth_video_call import MAP as OAUTH_VIDEO_MAP

        flag, routes_map = OAUTH_VIDEO_CONFIG, OAUTH_VIDEO_MAP
    elif args.video_call_create:
        from check_video_call_create import MAP as VIDEO_MAP

        flag, routes_map = "ZULIP_RUST_VIDEO_CALL_CONFIG", VIDEO_MAP
    elif args.invite_create:
        from check_invite_create import MAP as INVITE_CREATE_MAP
        from check_invite_create import exercise as exercise_invite_create
        from check_invite_create import policy_environment as cache_environment
        from check_invite_resend import CONFIG

        flag, routes_map, check = CONFIG, INVITE_CREATE_MAP, exercise_invite_create
    elif args.invite_resend:
        from check_invite_resend import CONFIG
        from check_invite_resend import MAP as INVITE_RESEND_MAP
        from check_invite_resend import exercise as exercise_invite_resend
        from check_invite_resend import policy_environment as cache_environment

        flag, routes_map, check = CONFIG, INVITE_RESEND_MAP, exercise_invite_resend
    elif args.bot_settings_write:
        from check_bot_settings_write import CONFIG
        from check_bot_settings_write import MAP as BOT_SETTINGS_WRITE_MAP
        from check_bot_settings_write import exercise as exercise_bot_settings_writes
        from check_bot_settings_write import settings_environment as cache_environment

        flag, routes_map, check = CONFIG, BOT_SETTINGS_WRITE_MAP, exercise_bot_settings_writes
    elif args.realm_settings_write:
        from check_realm_settings_write import CONFIG
        from check_realm_settings_write import MAP as REALM_SETTINGS_WRITE_MAP
        from check_realm_settings_write import exercise as exercise_realm_settings_writes
        from check_realm_settings_write import settings_environment as cache_environment

        flag, routes_map, check = CONFIG, REALM_SETTINGS_WRITE_MAP, exercise_realm_settings_writes
    elif args.realm_asset_upload:
        from check_realm_asset_upload import CONFIG
        from check_realm_asset_upload import MAP as REALM_ASSET_UPLOAD_MAP
        from check_realm_asset_upload import exercise as exercise_realm_asset_upload
        from check_realm_asset_upload import upload_environment as cache_environment

        flag, routes_map, check = CONFIG, REALM_ASSET_UPLOAD_MAP, exercise_realm_asset_upload
    elif args.realm_asset_writes:
        from check_realm_asset_write import CONFIG
        from check_realm_asset_write import MAP as REALM_ASSET_WRITE_MAP
        from check_realm_asset_write import assets_environment as cache_environment
        from check_realm_asset_write import exercise as exercise_realm_asset_writes

        flag, routes_map, check = CONFIG, REALM_ASSET_WRITE_MAP, exercise_realm_asset_writes
    elif args.attachment_upload:
        from check_attachment_upload import CONFIG
        from check_attachment_upload import MAP as ATTACHMENT_UPLOAD_MAP
        from check_attachment_upload import attachment_upload_environment as cache_environment
        from check_attachment_upload import exercise as exercise_attachment_upload

        flag, routes_map, check = CONFIG, ATTACHMENT_UPLOAD_MAP, exercise_attachment_upload
    elif args.attachment_delete:
        from check_attachment_delete import CONFIG
        from check_attachment_delete import MAP as ATTACHMENT_DELETE_MAP
        from check_attachment_delete import attachment_delete_environment as cache_environment
        from check_attachment_delete import exercise as exercise_attachment_delete

        flag, routes_map, check = CONFIG, ATTACHMENT_DELETE_MAP, exercise_attachment_delete
    elif args.attachment_urls:
        from check_attachment_url import CONFIG
        from check_attachment_url import MAP as ATTACHMENT_URL_MAP
        from check_attachment_url import exercise as exercise_attachment_urls

        flag, routes_map, check = CONFIG, ATTACHMENT_URL_MAP, exercise_attachment_urls
    elif args.channel_mutations:
        from check_channel_mutation_write import CONFIG
        from check_channel_mutation_write import MAP as CHANNEL_MUTATION_MAP
        from check_channel_mutation_write import exercise as exercise_channel_mutations

        flag, routes_map, check = CONFIG, CHANNEL_MUTATION_MAP, exercise_channel_mutations
    elif args.channel_create:
        from check_channel_create_write import CONFIG
        from check_channel_create_write import MAP as CHANNEL_CREATE_MAP
        from check_channel_create_write import exercise as exercise_channel_creation

        flag, routes_map, check = CONFIG, CHANNEL_CREATE_MAP, exercise_channel_creation
    elif args.own_subscription_writes:
        from check_own_subscription_write import CONFIG
        from check_own_subscription_write import MAP as OWN_SUBSCRIPTION_WRITE_MAP
        from check_own_subscription_write import exercise as exercise_own_subscription_write

        flag, routes_map, check = (
            CONFIG,
            OWN_SUBSCRIPTION_WRITE_MAP,
            exercise_own_subscription_write,
        )
    elif args.topic_delete:
        from check_topic_delete_write import CONFIG
        from check_topic_delete_write import MAP as TOPIC_DELETE_MAP
        from check_topic_delete_write import exercise as exercise_topic_delete

        flag, routes_map, check = CONFIG, TOPIC_DELETE_MAP, exercise_topic_delete
    elif args.message_delete:
        from check_message_delete_write import CONFIG
        from check_message_delete_write import MAP as MESSAGE_DELETE_MAP
        from check_message_delete_write import exercise as exercise_message_delete

        flag, routes_map, check = CONFIG, MESSAGE_DELETE_MAP, exercise_message_delete
    elif args.message_edits:
        from check_message_content_write import CONFIG, cache_environment
        from check_message_content_write import MAP as MESSAGE_CONTENT_MAP
        from check_message_content_write import exercise as exercise_message_edits

        flag, routes_map, check = CONFIG, MESSAGE_CONTENT_MAP, exercise_message_edits
    elif args.onboarding_write:
        from check_onboarding_write import CONFIG as ONBOARDING_CONFIG
        from check_onboarding_write import MAP as ONBOARDING_MAP
        from check_onboarding_write import exercise as exercise_onboarding
        from check_onboarding_write import onboarding_environment as cache_environment

        flag, routes_map, check = ONBOARDING_CONFIG, ONBOARDING_MAP, exercise_onboarding
    elif args.user_create:
        from check_user_create import CONFIG
        from check_user_create import MAP as CREATE_USER_MAP
        from check_user_create import create_user_environment as cache_environment
        from check_user_create import exercise as exercise_user_create

        flag, routes_map, check = CONFIG, CREATE_USER_MAP, exercise_user_create
    elif args.message_report:
        from check_message_report import CONFIG
        from check_message_report import MAP as REPORT_MAP
        from check_message_report import exercise as exercise_reports
        from check_message_report import report_environment as cache_environment

        flag, routes_map, check = CONFIG, REPORT_MAP, exercise_reports
    elif args.welcome_message:
        from check_welcome_message import CONFIG as WELCOME_CONFIG
        from check_welcome_message import MAP as WELCOME_MAP
        from check_welcome_message import cache_environment
        from check_welcome_message import exercise as exercise_welcome_message

        flag, routes_map, check = WELCOME_CONFIG, WELCOME_MAP, exercise_welcome_message
    elif args.message_sends:
        from check_message_send import CACHE_FLAG, cache_environment
        from check_message_send import MAP as MESSAGE_SEND_MAP
        from check_message_send import exercise as exercise_send_self

        flag, routes_map, check = CACHE_FLAG, MESSAGE_SEND_MAP, exercise_send_self
    elif args.flag_narrow:
        from check_narrow_flag_writes import MAP as NARROW_FLAG_MAP
        from check_narrow_flag_writes import exercise as exercise_narrow_flags

        flag, routes_map, check = (
            "ZULIP_RUST_MESSAGE_FLAG_WRITES",
            NARROW_FLAG_MAP,
            exercise_narrow_flags,
        )
    elif args.message_fetch:
        from check_message_fetch_reads import MAP as MESSAGE_FETCH_MAP
        from check_message_fetch_reads import exercise as exercise_message_fetch

        flag, routes_map, check = (
            "ZULIP_RUST_MESSAGE_FETCH_READ",
            MESSAGE_FETCH_MAP,
            exercise_message_fetch,
        )
    elif args.narrow_matches:
        from check_narrow_matches import MAP as NARROW_MATCH_MAP
        from check_narrow_matches import exercise as exercise_narrow_matches

        flag, routes_map, check = (
            "ZULIP_RUST_MESSAGE_NARROW_MATCHES",
            NARROW_MATCH_MAP,
            exercise_narrow_matches,
        )
    elif args.message_interactions:
        from check_message_interaction_writes import CACHE_FLAG, cache_environment
        from check_message_interaction_writes import MAP as MESSAGE_INTERACTION_MAP
        from check_message_interaction_writes import exercise as exercise_message_interactions

        flag, routes_map, check = CACHE_FLAG, MESSAGE_INTERACTION_MAP, exercise_message_interactions
    elif args.default_channels:
        from check_default_channel_writes import MAP as DEFAULT_CHANNEL_MAP
        from check_default_channel_writes import exercise as exercise_default_channels

        flag, routes_map, check = (
            "ZULIP_RUST_DEFAULT_CHANNEL_WRITES",
            DEFAULT_CHANNEL_MAP,
            exercise_default_channels,
        )
    elif args.muted_users:
        from check_muted_user_writes import CACHE_FLAG, cache_environment
        from check_muted_user_writes import MAP as MUTED_USER_MAP
        from check_muted_user_writes import exercise as exercise_muted_users

        flag, routes_map, check = CACHE_FLAG, MUTED_USER_MAP, exercise_muted_users
    elif args.dev_api_key:
        from check_dev_api_key import CONFIG
        from check_dev_api_key import MAP as DEV_API_KEY_MAP
        from check_dev_api_key import exercise as exercise_dev_api_key
        from check_user_settings_writes import cache_environment

        flag, routes_map, check = CONFIG, DEV_API_KEY_MAP, exercise_dev_api_key
    elif args.password_api_key:
        from check_password_api_key import CONFIG
        from check_password_api_key import MAP as PASSWORD_API_KEY_MAP
        from check_password_api_key import exercise as exercise_password_api_key

        flag, routes_map, check = CONFIG, PASSWORD_API_KEY_MAP, exercise_password_api_key
    elif args.session_api_key:
        from check_password_api_key import CONFIG
        from check_session_api_key import MAP as SESSION_API_KEY_MAP
        from check_session_api_key import exercise as exercise_session_api_key

        flag, routes_map, check = CONFIG, SESSION_API_KEY_MAP, exercise_session_api_key
    elif args.remote_push_registration:
        from check_remote_push_registration import CONFIG
        from check_remote_push_registration import MAP as REMOTE_REGISTRATION_MAP
        from check_remote_push_registration import exercise as exercise_remote_registration

        flag, routes_map, check = CONFIG, REMOTE_REGISTRATION_MAP, exercise_remote_registration
    elif args.zcommand:
        from check_user_settings_writes import CACHE_FLAG, cache_environment
        from check_zcommand import MAP as ZCOMMAND_MAP
        from check_zcommand import exercise as exercise_zcommand

        flag, routes_map, check = CACHE_FLAG, ZCOMMAND_MAP, exercise_zcommand
    elif args.user_settings:
        from check_user_settings_writes import CACHE_FLAG, cache_environment
        from check_user_settings_writes import MAP as USER_SETTINGS_MAP
        from check_user_settings_writes import exercise as exercise_user_settings

        flag, routes_map, check = CACHE_FLAG, USER_SETTINGS_MAP, exercise_user_settings
    else:
        flag, routes_map, check = "ZULIP_RUST_REALM_DOMAIN_WRITES", MAP, exercise
    with (
        tempfile.TemporaryDirectory(prefix="settings-", dir=root) as temporary,
        actor(primary) as primary_actor,
        actor(secondary) as secondary_actor,
        ExitStack() as stack,
    ):
        stage = Path(temporary)
        secret = stage / "signing-key"
        secret.touch(mode=0o600)
        secret.write_text(settings.SECRET_KEY)
        jwt_keys = None
        if args.api_jwt:
            from check_api_jwt import SETTINGS

            jwt_keys = SETTINGS
        loopback_settings: Mapping[str, str | bool | None] | None = None
        event_register_worker = None
        if args.event_register:
            from check_event_register import exercise as exercise_event_register
            from check_event_register import tornado_worker

            tornado = stack.enter_context(tornado_worker(stage))
            event_port, event_secret, config = tornado
            event_register_worker = (event_port, event_secret)

            def register_environment(_: Path) -> dict[str, str]:
                return config

            cache_environment = register_environment
            check = partial(exercise_event_register, tornado)
        if args.video_call_create or args.oauth_video_call or args.push_test or args.push_e2ee_test:
            from check_video_call_create import mock_provider

            provider = stack.enter_context(mock_provider())
            if args.push_e2ee_test:
                from check_push_e2ee_test import e2ee_environment
                from check_push_e2ee_test import exercise as exercise_push_e2ee
                from check_push_test import settings_for as push_settings

                loopback_settings = {**push_settings(provider), "ZILENCER_ENABLED": False}
                cache_environment = partial(e2ee_environment, provider)
                check = partial(exercise_push_e2ee, provider)
            elif args.push_test:
                from check_push_test import exercise as exercise_push_test
                from check_push_test import push_environment
                from check_push_test import settings_for as push_settings

                loopback_settings = push_settings(provider)
                cache_environment = partial(push_environment, provider)
                check = partial(exercise_push_test, provider)
            elif args.oauth_video_call:
                from check_oauth_video_call import exercise as exercise_oauth_video
                from check_oauth_video_call import oauth_environment
                from check_oauth_video_call import settings_for as oauth_settings

                loopback_settings = oauth_settings(provider)
                cache_environment = partial(oauth_environment, provider)
                check = partial(exercise_oauth_video, provider)
            else:
                from check_video_call_create import exercise as exercise_video_call

                loopback_settings = provider.settings()
                cache_environment = provider.environment
                check = partial(exercise_video_call, provider)
        assert check is not None
        with (
            shared_cache(stage, args.memcached),
            private_redis(stage, args.redis_server) as (redis, quota),
            private_activity_broker(stage / "broker", args.rabbitmq_server, args.epmd) as (
                broker,
                channel,
            ),
            private_read_proxy(
                ROOT,
                stage,
                args.nginx,
                args.uwsgi,
                args.venv,
                (routes_map,),
                openssl_bin=args.openssl,
                quota=quota,
                activity=broker,
                shared_test_cache=True,
                closed_realm_creation=args.invite_resend or args.invite_create,
                disable_billing=args.invite_create
                or args.realm_deactivate
                or args.user_create
                or args.bot_create,
                enqueue_email=args.realm_deactivate or args.user_create,
                loopback_service_settings=loopback_settings,
                jwt_keys=jwt_keys,
                password_api_key_fixture=args.password_api_key or args.session_api_key,
                dev_api_key_fixture=args.dev_api_key,
                user_creation_fixture=args.user_create,
                remote_registration_quota=args.remote_push_registration,
                event_register_worker=event_register_worker,
                presence_visibility_limits=args.presence,
                typing_channel_limit=typing_channel_limit,
                email_gateway_pattern=email_gateway_pattern,
                push_registration_shards=push_registration_shards,
                local_uploads=stage / "uploads"
                if args.realm_export_delete
                or args.attachment_delete
                or args.attachment_upload
                or args.channel_icon_upload
                or args.realm_asset_upload
                or args.realm_emoji_upload
                or args.avatar_upload
                else None,
            ) as proxy,
        ):
            check(
                proxy,
                primary_actor,
                secondary_actor,
                Events(channel, primary_actor),
                ActivityObserver(channel, broker.shards),
                {user.id: QuotaCounter(redis, quota, user.id) for user in (primary, secondary)},
                {
                    **(cache_environment(stage) if cache_environment is not None else {flag: "1"}),
                    "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(secret),
                    "ZULIP_RUST_DJANGO_AUTH_BACKENDS": json.dumps(settings.AUTHENTICATION_BACKENDS),
                    "ZULIP_RUST_SESSION_COOKIE_NAME": settings.SESSION_COOKIE_NAME,
                    "ZULIP_RUST_CSRF_COOKIE_NAME": settings.CSRF_COOKIE_NAME,
                    "ZULIP_RUST_WEB_POST_SCHEME": "https",
                    "ZULIP_RUST_CLIENT_IP_SOURCE": "proxy",
                    **rust_activity_environment(broker),
                    **rust_quota_environment(quota),
                },
            )


if __name__ == "__main__":
    main()

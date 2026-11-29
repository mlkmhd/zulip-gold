# ruff: noqa: INP001
"""Log into Django with Chrome and rehearse Rust reads with the same browser session."""

from __future__ import annotations

import argparse
import ctypes
import json
import os
import select
import signal
import socket
import ssl
import subprocess
import tempfile
import time
from collections.abc import Callable, Iterator
from contextlib import ExitStack, contextmanager, nullcontext, suppress
from pathlib import Path
from secrets import token_urlsafe
from typing import cast
from urllib.parse import urlencode

import django
from django.conf import settings
from read_activity_fixture import (
    ActivityObserver,
    private_activity_broker,
    rust_activity_environment,
)
from read_proxy_fixture import (
    private_read_proxy,
    validate_fixture,
    validate_local_root,
    verify_private_database,
    wait_until,
)
from read_quota_fixture import QuotaCounter, QuotaSample, private_redis, rust_quota_environment

from zerver.lib.partial import partial
from zerver.lib.test_rust_http import rust_http_service

ROOT = Path(__file__).resolve().parents[2]
HOST = "zulip.testserver:8880"
ORIGIN = f"https://{HOST}"
ATTACHMENTS = "/json/attachments"
REMINDERS = "/json/reminders"
NAVIGATION_VIEWS = "/json/navigation_views"
DRAFTS = "/json/drafts"
ALERT_WORDS = "/json/users/me/alert_words"
CHANNEL_LIST = "/json/streams"
EMOJI = "/json/realm/emoji"
BROWSER_CHANNEL_NAME = "Browser lookup Café"
CHANNEL_LOOKUP = "/json/get_stream_id?" + urlencode({"stream": BROWSER_CHANNEL_NAME})
CHANNEL_FOLDERS = "/json/channel_folders"
ARCHIVED_CHANNEL_FOLDERS = f"{CHANNEL_FOLDERS}?include_archived=true"
ACTIVITY_QUERIES = {
    "/json/saved_snippets": "get_saved_snippets",
    "/json/scheduled_messages": "fetch_scheduled_messages",
    "/json/realm/domains": "list_realm_domains",
    "/json/realm/linkifiers": "list_linkifiers",
    "/json/realm/profile_fields": "list_realm_custom_profile_fields",
    ATTACHMENTS: "list_by_user",
    CHANNEL_FOLDERS: "get_channel_folders",
    ARCHIVED_CHANNEL_FOLDERS: "get_channel_folders",
    EMOJI: "list_emoji",
    CHANNEL_LOOKUP: "json_get_stream_id",
    REMINDERS: "fetch_reminders",
    NAVIGATION_VIEWS: "get_navigation_views",
    DRAFTS: "fetch_drafts",
    ALERT_WORDS: "list_alert_words",
    CHANNEL_LIST: "get_streams_backend",
}
READS = tuple(ACTIVITY_QUERIES)
MAPS = (
    "saved-snippets-web-map.conf",
    "scheduled-messages-map.conf",
    "realm-domains-map.conf",
    "linkifiers-map.conf",
    "profile-fields-map.conf",
    "channel-folders-map.conf",
    "attachments-map.conf",
    "realm-emoji-map.conf",
    "channel-id-map.conf",
    "user-status-map.conf",
    "reminders-map.conf",
    "navigation-views-map.conf",
    "drafts-map.conf",
    "alert-words-map.conf",
    "channel-list-map.conf",
    "channel-details-map.conf",
    "subscription-status-map.conf",
    "subscribed-channels-map.conf",
    "channel-members-map.conf",
    "read-receipts-map.conf",
    "user-group-details-map.conf",
    "user-group-membership-map.conf",
    "user-groups-map.conf",
)
ROUTES = (
    (1, ("saved-snippets-web-routes.conf",)),
    (
        2,
        (
            "scheduled-messages-routes.conf",
            "realm-domains-routes.conf",
            "linkifiers-routes.conf",
            "profile-fields-routes.conf",
            "channel-folders-routes.conf",
            "attachments-routes.conf",
            "realm-emoji-routes.conf",
            "channel-id-routes.conf",
            "user-status-routes.conf",
            "reminders-routes.conf",
            "navigation-views-routes.conf",
            "drafts-routes.conf",
            "alert-words-routes.conf",
            "channel-list-routes.conf",
            "channel-details-routes.conf",
            "subscription-status-routes.conf",
            "subscribed-channels-routes.conf",
            "channel-members-routes.conf",
            "read-receipts-routes.conf",
            "user-group-details-routes.conf",
            "user-group-membership-routes.conf",
            "user-groups-routes.conf",
        ),
    ),
)


class SECItem(ctypes.Structure):
    _fields_ = [("type", ctypes.c_int), ("data", ctypes.c_void_p), ("length", ctypes.c_uint)]


class CertTrust(ctypes.Structure):
    _fields_ = [("ssl", ctypes.c_uint), ("email", ctypes.c_uint), ("object", ctypes.c_uint)]


def install_anchor(db: Path, certificate_der: bytes) -> None:
    db.mkdir(parents=True, mode=0o700)
    n = ctypes.CDLL("libnss3.so")

    def fn(name: str, result: type | None, *args: type) -> Callable[..., int | None]:
        f = getattr(n, name)
        f.restype = result
        f.argtypes = args
        return cast(Callable[..., int | None], f)

    ptr, cstr, status = ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int
    assert fn("NSS_InitReadWrite", status, cstr)(f"sql:{db}".encode()) == 0
    slot = fn("PK11_GetInternalKeySlot", ptr)()
    assert slot
    certificate = None
    try:
        if fn("PK11_NeedUserInit", status, ptr)(slot):
            assert fn("PK11_InitPin", status, ptr, cstr, cstr)(slot, None, b"") == 0
        raw = ctypes.create_string_buffer(certificate_der)
        item = SECItem(0, ctypes.cast(raw, ptr), len(certificate_der))
        certdb = fn("CERT_GetDefaultCertDB", ptr)()
        certificate = fn(
            "CERT_NewTempCertificate", ptr, ptr, ctypes.POINTER(SECItem), cstr, status, status
        )(certdb, ctypes.byref(item), None, 0, 1)
        assert certificate
        assert (
            fn("PK11_ImportCert", status, ptr, ptr, ctypes.c_ulong, cstr, status)(
                slot, certificate, 0, b"Zulip private pilot", 0
            )
            == 0
        )
        trust = CertTrust()
        assert (
            fn("CERT_DecodeTrustString", status, ctypes.POINTER(CertTrust), cstr)(
                ctypes.byref(trust), b"C,,"
            )
            == 0
        )
        assert (
            fn("CERT_ChangeCertTrust", status, ptr, ptr, ctypes.POINTER(CertTrust))(
                certdb, certificate, ctypes.byref(trust)
            )
            == 0
        )
    finally:
        if certificate:
            fn("CERT_DestroyCertificate", None, ptr)(certificate)
        fn("PK11_FreeSlot", None, ptr)(slot)
        assert fn("NSS_Shutdown", status)() == 0


@contextmanager
def chrome(
    args: argparse.Namespace, directory: Path
) -> Iterator[Callable[[dict[str, object]], dict[str, object]]]:
    home = directory / "browser-home"
    home.mkdir(mode=0o700)
    certificate = ssl.PEM_cert_to_DER_cert((directory / "localhost.crt").read_text())
    # Chrome on Linux uses an NSS store in one of these locations.
    # Both are under this disposable home, not the user's trust store.
    install_anchor(home / ".pki/nssdb", certificate)
    install_anchor(home / ".local/share/pki/nssdb", certificate)
    arguments = [
        str(args.node),
        str(Path(__file__).with_suffix(".cjs")),
        str(args.puppeteer),
        str(args.chrome),
        str(home / "profile"),
        ORIGIN,
    ]
    env = {"PATH": "/usr/bin:/bin", "HOME": str(home), "LANG": "ctypes.UTF-8"}
    with (
        (directory / "chrome.log").open("w") as errors,
        subprocess.Popen(
            arguments,
            cwd=directory,
            env=env,
            text=True,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=errors,
            start_new_session=True,
        ) as child,
    ):
        commands, replies = child.stdin, child.stdout
        assert commands is not None and replies is not None

        def send(command: dict[str, object]) -> dict[str, object]:
            commands.write(json.dumps(command) + "\n")
            commands.flush()
            ready, _, _ = select.select([replies], [], [], 15)
            if not ready:
                raise RuntimeError("private browser did not respond")
            line = replies.readline()
            if not line:
                raise RuntimeError("private browser exited: " + errors_last(directory))
            return json.loads(line)

        try:
            yield send
        finally:
            commands.close()
            try:
                child.wait(timeout=6)
            except subprocess.TimeoutExpired:
                with suppress(ProcessLookupError):
                    os.killpg(child.pid, signal.SIGKILL)
                child.wait(timeout=5)


def errors_last(directory: Path) -> str:
    lines = (directory / "chrome.log").read_text(errors="replace").splitlines()
    return lines[-1] if lines else "no browser message"


def pilot(args: argparse.Namespace, directory: Path) -> None:
    from check_read_receipts import seed_accounting_message
    from check_scheduled_messages_read_proxy import seed_reminder_cards
    from django.utils.timezone import now

    from zerver.actions.user_groups import check_add_user_group
    from zerver.lib.stream_subscription import get_user_subscribed_streams
    from zerver.lib.streams import create_stream_if_needed
    from zerver.models import (
        AlertWord,
        Attachment,
        ChannelFolder,
        CustomProfileField,
        Draft,
        GroupGroupMembership,
        NavigationView,
        RealmEmoji,
        RealmFilter,
        UserMessage,
        UserProfile,
        UserStatus,
    )
    from zerver.models.clients import get_client

    member = UserProfile.objects.get(realm__string_id="zulip", delivery_email="hamlet@zulip.com")
    assert member.realm.host == "zulip.testserver"
    assert not member.is_bot and member.is_active and member.rate_limits == ""
    assert settings.SESSION_COOKIE_NAME == "__Host-sessionid" and settings.SESSION_COOKIE_SECURE
    assert settings.CSRF_COOKIE_NAME == "__Host-csrftoken" and settings.CSRF_COOKIE_SECURE
    assert "zproject.backends.EmailAuthBackend" in settings.AUTHENTICATION_BACKENDS
    previous_password = member.password
    password = token_urlsafe(24)
    member.set_password(password)
    member.save(update_fields=["password"])
    try:
        with ExitStack() as rows:
            linkifier = RealmFilter.objects.create(
                realm=member.realm,
                pattern=r"پیگیری-(?P<id>[0-9]+)",
                url_template="https://links.example.test/issues/{id}",
                example_input="پیگیری-21",
                reverse_template="پیگیری-{id}",
                alternative_url_templates=["https://another.example.test/{id}"],
            )
            rows.callback(linkifier.delete)
            field = CustomProfileField.objects.create(
                realm=member.realm,
                name="گروه آزمایشی",
                hint="نمونهٔ محلی",
                field_type=CustomProfileField.SHORT_TEXT,
                required=True,
                display_in_profile_summary=True,
                editable_by_user=False,
            )
            rows.callback(field.delete)
            archived_folder = ChannelFolder.objects.create(
                realm=member.realm, name="Archived browser fixture", order=-901, is_archived=True
            )
            rows.callback(archived_folder.delete)
            active_folder = ChannelFolder.objects.create(
                realm=member.realm, name="پوشهٔ مرورگر", creator=member, order=-902
            )
            rows.callback(active_folder.delete)
            another = (
                UserProfile.objects.filter(realm=member.realm, is_bot=False)
                .exclude(id=member.id)
                .first()
            )
            assert another is not None
            attachment_ids = []
            for owner, name in (
                (member, "پیوست مرورگر.txt"),
                (another, "other-browser-fixture.txt"),
            ):
                attachment = Attachment.objects.create(
                    owner=owner,
                    realm=owner.realm,
                    file_name=name,
                    path_id=f"{member.realm_id}/private-browser-fixture/{name}",
                    size=100,
                )
                rows.callback(attachment.delete)
                attachment_ids.append(attachment.id)
            emoji = RealmEmoji.objects.create(
                realm=member.realm,
                author=member,
                name="browser-fixture-emoji",
                file_name="browser-fixture-emoji.png",
            )
            rows.callback(emoji.delete)
            channel, created = create_stream_if_needed(member.realm, BROWSER_CHANNEL_NAME)
            if created:
                rows.callback(channel.delete)
            subscribed_channel = (
                get_user_subscribed_streams(member)
                .filter(invite_only=False, deactivated=False)
                .order_by("id")
                .first()
            )
            assert subscribed_channel is not None and subscribed_channel != channel
            client = get_client("website")
            status = UserStatus.objects.create(
                user_profile=member,
                client=client,
                timestamp=now(),
                status_text="در حال آزمایش ☀",
            )
            rows.callback(status.delete)
            reminders = seed_reminder_cards(member, (), rows)
            receipt_message = seed_accounting_message(member)
            rows.callback(receipt_message.delete)
            populated_message = seed_accounting_message(member)
            rows.callback(populated_message.delete)
            reader = UserProfile.objects.get(
                realm_id=member.realm_id,
                delivery_email="othello@zulip.com",
                is_active=True,
                is_bot=False,
            )
            assert reader.id != member.id and reader.send_read_receipts
            assert member.enable_drafts_synchronization
            own_word, other_word = "واژهٔ مرورگر", "other browser alert"
            before_words = AlertWord.objects.filter(user_profile=member)
            expected_alert_words = sorted([*before_words.values_list("word", flat=True), own_word])
            assert other_word not in expected_alert_words
            for user, value in ((member, own_word), (reader, other_word)):
                alert_word = AlertWord.objects.create(
                    user_profile=user, realm=user.realm, word=value
                )
                rows.callback(alert_word.delete)
            personal_view = NavigationView.objects.create(
                user=member,
                fragment="inbox",
                is_pinned=True,
                name="نمای مرورگر",
            )
            other_view = NavigationView.objects.create(
                user=reader,
                fragment="narrow/is/alerted",
                is_pinned=False,
                name="Other view",
            )
            rows.callback(personal_view.delete)
            rows.callback(other_view.delete)
            draft = Draft.objects.create(
                user_profile=member,
                recipient=channel.recipient,
                topic="موضوع آزمایشی",
                content="پیش‌نویس مرورگر ☀",
                last_edit_time=now(),
            )
            other_draft = Draft.objects.create(
                user_profile=reader,
                topic="",
                content="Other draft",
                last_edit_time=now(),
            )
            rows.callback(draft.delete)
            rows.callback(other_draft.delete)
            group = check_add_user_group(
                member.realm, "Browser read pilot group", [member], acting_user=member
            )
            rows.callback(group.delete)
            subgroup = check_add_user_group(
                member.realm, "Browser read pilot subgroup", [reader], acting_user=member
            )
            rows.callback(subgroup.delete)
            membership = GroupGroupMembership.objects.create(supergroup=group, subgroup=subgroup)
            rows.callback(membership.delete)
            UserMessage.objects.create(
                message=populated_message,
                user_profile=reader,
                flags=1 << UserMessage.flags.read.number,
            )
            run_session(
                args,
                directory,
                member.delivery_email,
                password,
                member.id,
                client.id,
                {
                    "id": linkifier.id,
                    "pattern": linkifier.pattern,
                    "url_template": linkifier.url_template,
                    "example_input": linkifier.example_input,
                    "reverse_template": linkifier.reverse_template,
                    "alternative_url_templates": linkifier.alternative_url_templates,
                },
                dict(field.as_dict()),
                (active_folder.id, archived_folder.id),
                (attachment_ids[0], attachment_ids[1]),
                {
                    EMOJI: {"id": str(emoji.id), "name": emoji.name, "author_id": member.id},
                    CHANNEL_LOOKUP: {"stream_id": channel.id},
                    f"/json/users/{member.id}/status": {"status_text": status.status_text},
                },
                reminders[member.id],
                subscribed_channel.id,
                {receipt_message.id: [], populated_message.id: [reader.id]},
                group.id,
                [member.id, reader.id],
                subgroup.id,
                {
                    "fragment": personal_view.fragment,
                    "name": personal_view.name,
                    "is_pinned": personal_view.is_pinned,
                },
                draft.to_dict(),
                expected_alert_words,
            )
            assert sorted(before_words.values_list("word", flat=True)) == expected_alert_words
    finally:
        member.password = previous_password
        member.save(update_fields=["password"])


def run_session(
    args: argparse.Namespace,
    directory: Path,
    username: str,
    password: str,
    user_id: int,
    client_id: int,
    expected_linkifier: dict[str, object],
    expected_profile_field: dict[str, object],
    expected_folder_ids: tuple[int, int],
    expected_attachment_ids: tuple[int, int],
    expected_new_reads: dict[str, dict[str, str | int]],
    expected_reminders: list[dict[str, object]],
    subscribed_channel_id: int,
    expected_receipts: dict[int, list[int]],
    group_id: int,
    expected_group_members: list[int],
    expected_subgroup_id: int,
    expected_navigation_view: dict[str, object],
    expected_draft: dict[str, object],
    expected_alert_words: list[str],
) -> None:
    status_path = f"/json/users/{user_id}/status"
    channel_id = expected_new_reads[CHANNEL_LOOKUP]["stream_id"]
    details_path = f"/json/streams/{channel_id}"
    subscribed_path = f"/json/users/{user_id}/subscriptions/{subscribed_channel_id}"
    unsubscribed_path = f"/json/users/{user_id}/subscriptions/{channel_id}"
    members_path = f"/json/streams/{subscribed_channel_id}/members"
    joined_channels_path = f"/json/users/{user_id}/channels"
    receipts_by_path = {
        f"/json/messages/{message_id}/read_receipts": readers
        for message_id, readers in expected_receipts.items()
    }
    groups_path = "/json/user_groups"
    group_members_path = f"{groups_path}/{group_id}/members"
    subgroups_path = f"{groups_path}/{group_id}/subgroups"
    group_details = {
        group_members_path: ("members", sorted(expected_group_members)),
        subgroups_path: ("subgroups", [expected_subgroup_id]),
    }
    (inherited_member_id,) = (
        member_id for member_id in expected_group_members if member_id != user_id
    )
    membership_path = f"{group_members_path}/{inherited_member_id}"
    direct_membership_path = f"{membership_path}?direct_member_only=true"
    membership_results = {membership_path: True, direct_membership_path: False}
    reads = (
        *READS,
        status_path,
        details_path,
        subscribed_path,
        unsubscribed_path,
        members_path,
        joined_channels_path,
        *receipts_by_path,
        groups_path,
        *group_details,
        *membership_results,
    )
    queries = {
        **ACTIVITY_QUERIES,
        status_path: "get_status_backend",
        details_path: "get_stream_backend",
        subscribed_path: "get_subscription_backend",
        unsubscribed_path: "get_subscription_backend",
        members_path: "get_subscribers_backend",
        joined_channels_path: "get_subscribed_channels_backend",
        **dict.fromkeys(receipts_by_path, "read_receipts"),
        groups_path: "get_user_groups",
        group_members_path: "get_user_group_members",
        subgroups_path: "get_subgroups_of_user_group",
        **dict.fromkeys(membership_results, "get_is_user_group_member"),
    }
    redis_context = (
        private_redis(directory, args.redis_server)
        if args.redis_server is not None
        else nullcontext()
    )
    broker_context = (
        private_activity_broker(directory / "rabbit", args.rabbitmq_server, args.epmd)
        if args.rabbitmq_server is not None
        else nullcontext()
    )
    with (
        redis_context as redis_fixture,
        broker_context as activity_fixture,
        private_read_proxy(
            ROOT,
            directory,
            args.nginx,
            args.uwsgi,
            args.venv,
            MAPS,
            openssl_bin=args.openssl,
            browser_login=True,
            quota=redis_fixture[1] if redis_fixture is not None else None,
            activity=activity_fixture[0] if activity_fixture is not None else None,
        ) as proxy,
        chrome(args, directory) as browser,
    ):
        counter = QuotaCounter(*redis_fixture, user_id) if redis_fixture is not None else None
        activity = (
            ActivityObserver(activity_fixture[1], activity_fixture[0].shards)
            if activity_fixture is not None
            else None
        )
        service_environment: dict[str, str] = {}
        if redis_fixture is not None and activity_fixture is not None:
            service_environment = {
                **rust_quota_environment(redis_fixture[1]),
                **rust_activity_environment(activity_fixture[0]),
            }

        def record(
            before: QuotaSample | None,
            response: dict[str, object],
            path: str,
            started: int,
        ) -> None:
            quota = response.pop("quota")
            if counter is not None:
                assert before is not None and isinstance(quota, dict)
                headers = {
                    name: quota[name.lower()]
                    for name in (
                        "X-RateLimit-Limit",
                        "X-RateLimit-Remaining",
                        "X-RateLimit-Reset",
                        "Retry-After",
                    )
                }
                counter.record_allowed(before, (200, b"", headers, None), path)
            if activity is not None:
                activity.expect(
                    user_id=user_id,
                    client_id=client_id,
                    query=queries[path],
                    since=started,
                    label=path,
                )

        wait_until(lambda: proxy.request("OPTIONS", HOST, {}, READS[0])[0] == 204)
        before = counter.sample() if counter is not None else None
        started = int(time.time())
        login = browser({"action": "login", "username": username, "password": password})
        assert login.pop("loggedIn") is True and login["status"] == 200
        # The real form redirects to one successful saved-snippet read.
        record(before, login, READS[0], started)
        if activity is not None:
            activity.assert_empty()

        def observe(path: str) -> tuple[dict[str, object], str]:
            proxy.marker += 1
            marker = str(proxy.marker)
            start = proxy.access_log.stat().st_size
            before = counter.sample() if counter is not None else None
            started = int(time.time())
            result = browser({"action": "read", "path": path, "marker": marker})
            if result["status"] == 200:
                record(before, result, path, started)
            else:
                assert result.pop("quota") == dict.fromkeys(
                    (
                        "x-ratelimit-limit",
                        "x-ratelimit-remaining",
                        "x-ratelimit-reset",
                        "retry-after",
                    )
                )
                if counter is not None:
                    assert before is not None and counter.sample().arrival == before.arrival
                if activity is not None:
                    activity.assert_empty()
            routes: list[str] = []

            def logged() -> bool:
                with proxy.access_log.open(encoding="ascii") as log:
                    log.seek(start)
                    for line in log:
                        if line.startswith(marker + " ") and line.endswith("\n"):
                            routes.extend(line.split())
                            return True
                return False

            wait_until(logged, timeout=3)
            assert routes[:2] == [marker, "GET"]
            assert int(routes[4]) == result["status"]
            # nginx logs the internally rewritten URI for the standard error page.
            expected_uri = "/api_5xx.json" if result["status"] == 502 else path.partition("?")[0]
            assert routes[2] == expected_uri
            if path == "/json/realm/domains" and result["status"] == 200:
                data = result["body"]
                assert isinstance(data, dict)
                data["domains"].sort(key=lambda row: row["domain"])
            if path == ATTACHMENTS and result["status"] == 200:
                data = result["body"]
                assert isinstance(data, dict)
                data["attachments"].sort(key=lambda row: row["id"])
                for row in data["attachments"]:
                    row["message_ids"].sort()
            if path == joined_channels_path and result["status"] == 200:
                data = result["body"]
                assert isinstance(data, dict)
                ids = data["subscribed_channel_ids"]
                assert isinstance(ids, list) and all(type(value) is int for value in ids)
                assert len(ids) > 1 and len(ids) == len(set(ids))
                assert subscribed_channel_id in ids and channel_id not in ids
                # OpenAPI specifies membership, not ordering. Preserve the
                # multiplicity check above, and compare the complete payload.
                data["subscribed_channel_ids"] = sorted(ids)
            if path in group_details and result["status"] == 200:
                data = result["body"]
                assert isinstance(data, dict)
                key, expected_ids = group_details[path]
                ids = data[key]
                assert isinstance(ids, list) and all(type(value) is int for value in ids)
                assert sorted(ids) == expected_ids
                data[key] = sorted(ids)
            if path in membership_results and result["status"] == 200:
                data = result["body"]
                assert isinstance(data, dict)
                assert data["is_user_group_member"] is membership_results[path]
            if path == ALERT_WORDS and result["status"] == 200:
                data = result["body"]
                assert isinstance(data, dict)
                words = data["alert_words"]
                assert isinstance(words, list) and all(type(word) is str for word in words)
                assert sorted(words) == expected_alert_words
                # Compare the full payload while ignoring unspecified list order.
                data["alert_words"] = sorted(words)
            return result, routes[3]

        def current_workers() -> set[str]:
            master_pid = (directory / "nginx.pid").read_text().strip()
            assert master_pid.isdecimal()
            return set(Path(f"/proc/{master_pid}/task/{master_pid}/children").read_text().split())

        def reconfigure(change: Callable[[], None]) -> None:
            previous = current_workers()
            assert len(previous) == 1
            change()

            def settled() -> bool:
                current = current_workers()
                return len(current) == 1 and current.isdisjoint(previous)

            # Observe the private worker generation without adding HTTP traffic.
            try:
                wait_until(settled, timeout=6)
            except RuntimeError as error:
                raise RuntimeError(
                    f"private reload did not settle: old={sorted(previous)}, current={sorted(current_workers())}"
                ) from error

        original = {}
        for path in reads:
            result, peer = observe(path)
            assert result["status"] == 200 and peer == proxy.django_address
            if path == "/json/realm/linkifiers":
                data = result["body"]
                assert isinstance(data, dict)
                assert expected_linkifier in data["linkifiers"]
            if path == "/json/realm/profile_fields":
                data = result["body"]
                assert isinstance(data, dict)
                assert expected_profile_field in data["custom_fields"]
            if path in (CHANNEL_FOLDERS, ARCHIVED_CHANNEL_FOLDERS):
                data = result["body"]
                assert isinstance(data, dict)
                selected = [
                    row for row in data["channel_folders"] if row["id"] in expected_folder_ids
                ]
                expected_folders = (
                    expected_folder_ids
                    if path == ARCHIVED_CHANNEL_FOLDERS
                    else expected_folder_ids[:1]
                )
                assert tuple(row["id"] for row in selected) == expected_folders
                assert selected[0]["name"] == "پوشهٔ مرورگر"
                assert selected[0]["creator_id"] == user_id and not selected[0]["is_archived"]
                if path == ARCHIVED_CHANNEL_FOLDERS:
                    assert selected[1]["creator_id"] is None and selected[1]["is_archived"]
            if path == ATTACHMENTS:
                data = result["body"]
                assert isinstance(data, dict)
                own_id, other_id = expected_attachment_ids
                observed = [
                    (row["id"], row["name"])
                    for row in data["attachments"]
                    if row["id"] in (own_id, other_id)
                ]
                assert observed == [(own_id, "پیوست مرورگر.txt")]
            if path == REMINDERS:
                data = result["body"]
                assert isinstance(data, dict)
                assert data["reminders"] == expected_reminders
            if path == CHANNEL_LIST:
                data = result["body"]
                assert isinstance(data, dict)
                assert [
                    stream["name"]
                    for stream in data["streams"]
                    if stream["stream_id"] == channel_id
                ] == [BROWSER_CHANNEL_NAME]
            if path == details_path:
                data = result["body"]
                assert isinstance(data, dict)
                assert data["stream"]["stream_id"] == channel_id
                assert data["stream"]["name"] == BROWSER_CHANNEL_NAME
            if path in (subscribed_path, unsubscribed_path):
                data = result["body"]
                assert isinstance(data, dict)
                assert data["is_subscribed"] is (path == subscribed_path)
            if path == members_path:
                data = result["body"]
                assert isinstance(data, dict)
                assert user_id in data["subscribers"]
            if path in receipts_by_path:
                data = result["body"]
                assert isinstance(data, dict)
                assert data["user_ids"] == receipts_by_path[path]
            if path == groups_path:
                data = result["body"]
                assert isinstance(data, dict)
                assert data["user_groups"]
            if path in expected_new_reads:
                data = result["body"]
                assert isinstance(data, dict)
                expected_fields = expected_new_reads[path]
                if path == EMOJI:
                    data = data["emoji"][expected_fields["id"]]
                elif path == status_path:
                    data = data["status"]
                assert {key: data[key] for key in expected_fields} == expected_fields, path
            if path == NAVIGATION_VIEWS:
                data = result["body"]
                assert isinstance(data, dict)
                assert data["navigation_views"] == [expected_navigation_view]
            if path == DRAFTS:
                data = result["body"]
                assert isinstance(data, dict)
                assert data["count"] == 1 and data["drafts"] == [expected_draft]
            original[path] = result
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
                "ZULIP_RUST_EMOJI_URL_BASE": "/user_avatars/",
                "ZULIP_RUST_CHANNEL_ID_READ_PILOT": "1",
                "ZULIP_RUST_USER_STATUS_READ_PILOT": "1",
                "ZULIP_RUST_CHANNEL_LIST_READ_PILOT": "1",
                "ZULIP_RUST_CHANNEL_DETAILS_READ_PILOT": "1",
                "ZULIP_RUST_SUBSCRIPTION_STATUS_READ_PILOT": "1",
                "ZULIP_RUST_SUBSCRIBED_CHANNELS_READ_PILOT": "1",
                "ZULIP_RUST_CHANNEL_MEMBERS_READ_PILOT": "1",
                "ZULIP_RUST_READ_RECEIPTS_READ_PILOT": "1",
                "ZULIP_RUST_USER_GROUP_READ_PILOT": "1",
                "ZULIP_RUST_USER_GROUP_DETAIL_READ_PILOT": "1",
                "ZULIP_RUST_USER_GROUP_MEMBERSHIP_READ_PILOT": "1",
                **service_environment,
            }
        ) as rust_port:
            rust_address = f"127.0.0.1:{rust_port}"

            def enable_routes(routes: tuple[str, ...], port: int, count: int) -> None:
                proxy.enable_routes(routes, port, upstreams_per_route=count)

            for count, routes in ROUTES:
                reconfigure(partial(enable_routes, routes, rust_port, count))
            for path, expected in original.items():
                assert observe(path) == (expected, rust_address), path

        for path in reads:
            result, peer = observe(path)
            assert peer == rust_address and result == {
                "status": 502,
                "body": json.loads(proxy.error_body()),
            }, path
        for _, routes in ROUTES:
            for route in routes:
                reconfigure(partial(proxy.disable_route, route))
        for path, expected in original.items():
            assert observe(path) == (expected, proxy.django_address), path
        if counter is not None and activity is not None:
            counter.verify_total(1 + 3 * len(reads))
            assert activity.count == 1 + 3 * len(reads)
            activity.assert_empty()
            print(
                f"{1 + 3 * len(reads)} successful browser reads each charged once and "
                f"produced one activity; {len(reads)} outage reads did neither.",
                flush=True,
            )
        print(
            f"One Chrome password-form login retained its secure session across "
            f"{3 * len(reads)} routed reads and {len(reads)} outage checks.",
            flush=True,
        )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    for option in (
        "fixture-root",
        "nginx",
        "openssl",
        "uwsgi",
        "venv",
        "chrome",
        "node",
        "puppeteer",
    ):
        parser.add_argument(f"--{option}", type=Path, required=True)
    for option in ("redis-server", "rabbitmq-server", "epmd"):
        parser.add_argument(f"--{option}", type=Path)
    args = parser.parse_args()
    services = (args.redis_server, args.rabbitmq_server, args.epmd)
    if any(services) and not all(path is not None and path.is_absolute() for path in services):
        parser.error(
            "combined acceptance requires absolute --redis-server, --rabbitmq-server and --epmd paths"
        )
    if not all(
        getattr(args, name).is_absolute()
        for name in ("nginx", "openssl", "uwsgi", "venv", "chrome", "node", "puppeteer")
    ):
        parser.error("supply absolute paths to the cached browser and test tools")
    root = args.fixture_root.resolve(strict=True)
    validate_local_root(root)
    if socket.if_nameindex() != [(1, "lo")]:
        raise RuntimeError("the browser requires a separate network namespace with only loopback")
    if len(Path("/proc/net/route").read_text().splitlines()) != 1:
        raise RuntimeError("the browser fixture may not have external routes")
    if any(name.startswith("ZULIP_RUST_") and name != "ZULIP_RUST_HTTP_BIN" for name in os.environ):
        raise RuntimeError("use a scrubbed environment with only ZULIP_RUST_HTTP_BIN configured")
    validate_fixture(root)
    django.setup()
    verify_private_database()
    with tempfile.TemporaryDirectory(prefix="net.", dir=root) as directory:
        pilot(args, Path(directory))


if __name__ == "__main__":
    main()

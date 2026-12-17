# ruff: noqa: INP001
"""Compare new-account state and ordered effects inside an isolated realm."""

from __future__ import annotations

import json
from pathlib import Path
from statistics import median
from time import perf_counter, time
from urllib.parse import urlencode

from check_draft_workflow import Actor, Events
from check_onboarding_write import onboarding_environment
from check_user_settings_writes import CACHE_FLAG
from check_user_settings_writes import cache_environment as profile_environment
from check_welcome_message import cache_environment as message_environment
from django.conf import settings
from django.contrib.auth.hashers import Argon2PasswordHasher
from django.templatetags.static import static
from read_activity_fixture import ActivityObserver
from read_proxy_fixture import PrivateReadProxy, wait_until
from read_quota_fixture import QuotaCounter

from zerver.lib.test_rust_http import rust_http_service

CONFIG = "ZULIP_RUST_USER_CREATE_CONFIG"
MAP = "user-create-map.conf"
ROUTES = "user-directory-routes.conf"
QUEUE = "deferred_email_senders"
FORM = {"Content-Type": "application/x-www-form-urlencoded", "Accept-Language": "en"}
PASSWORD = "Only a synthetic account rehearsal yZ8!p6K13"


def create_user_environment(stage: Path) -> dict[str, str]:
    from zerver.lib.email_notifications import welcome_sender_information

    sender_name, sender_email = welcome_sender_information()
    video = onboarding_environment(stage)
    cache = profile_environment(stage)
    config = stage / "user-creation.json"
    config.touch(mode=0o600)
    config.write_text(
        json.dumps(
            {
                "corporate_enabled": settings.CORPORATE_ENABLED,
                "billing_enabled": False,
                "ldap_enabled": "zproject.backends.ZulipLDAPAuthBackend"
                in settings.AUTHENTICATION_BACKENDS,
                "development_log_emails": False,
                "standard_password_hasher": True,
                "minimum_length": 8,
                "maximum_length": 100,
                "minimum_guesses": 10000,
                "root_url": settings.ROOT_DOMAIN_URI,
                "external_host": settings.EXTERNAL_HOST,
                "external_url_scheme": settings.EXTERNAL_URI_SCHEME,
                "email_sender_name": sender_name,
                "email_sender_address": sender_email,
                "profile_cache_manifest": cache[CACHE_FLAG],
                "welcome_bot_email": settings.WELCOME_BOT,
                "navigation_video_url": settings.NAVIGATION_TOUR_VIDEO_URL,
                "default_avatar_uri": settings.DEFAULT_AVATAR_URI
                or static("images/default-avatar.png"),
                "gravatar_enabled": settings.ENABLE_GRAVATAR,
                "gravatar_realm_overrides": settings.GRAVATAR_REALM_OVERRIDE,
            }
        )
    )
    return {
        **message_environment(stage),
        **{
            name: value
            for name, value in video.items()
            if name
            in (
                "ZULIP_RUST_SCHEDULED_VIDEO_PROXY_CONFIG",
                "ZULIP_RUST_SCHEDULED_INLINE_IMAGE_PREVIEW",
            )
        },
        CONFIG: str(config),
    }


def exercise(
    proxy: PrivateReadProxy,
    admin: Actor,
    member: Actor,
    events: Events,
    activity: ActivityObserver,
    counters: dict[int, QuotaCounter],
    environment: dict[str, str],
) -> None:

    from zerver.lib.cache import cache_delete, user_profile_by_id_cache_key
    from zerver.models import (
        DefaultStream,
        DirectMessageGroup,
        Message,
        OnboardingStep,
        OnboardingUserMessage,
        Realm,
        RealmAuditLog,
        RealmUserDefault,
        Recipient,
        UserGroupMembership,
        UserMessage,
        UserProfile,
    )
    from zerver.models.clients import get_client
    from zerver.models.realm_audit_logs import AuditLogEventType
    from zerver.models.users import get_system_bot

    realm = admin.user.realm
    actor = UserProfile.objects.filter(id=admin.id)
    defaults = RealmUserDefault.objects.filter(realm=realm)
    all_streams = DefaultStream.objects.filter(realm=realm)
    onboarding = OnboardingUserMessage.objects.filter(realm=realm)
    old_streams = list(all_streams)
    old_onboarding = list(onboarding)
    before_defaults = defaults.values("email_address_visibility").get()
    updates = {
        "default_language": "en",
        "default_avatar_source": UserProfile.AVATAR_FROM_GRAVATAR,
        "welcome_message_custom_text": "",
        "send_welcome_emails": False,
        "emails_restricted_to_domains": False,
        "disallow_disposable_email_addresses": False,
        "require_unique_names": False,
        "waiting_period_threshold": 0,
        "signup_announcements_stream": None,
    }
    realm_row = Realm.objects.filter(id=realm.id)
    initial_settings = realm_row.values(*updates).get()
    can_create = actor.values_list("can_create_users", flat=True).get()
    bot = get_system_bot(settings.WELCOME_BOT, realm.id)
    client = get_client("website")
    email = "stage-three-create@fixture.invalid"
    new_users = UserProfile.objects.filter(realm=realm, delivery_email=email)
    assert not new_users.exists()
    events.channel.queue_declare(QUEUE, durable=True)
    snapshots: list[object] = []
    sent = Message.objects.none()
    expected_requests = 0

    def ready(upstream: str) -> None:
        consecutive = 0

        def serving() -> bool:
            nonlocal consecutive
            response, observed = proxy.observe(
                "POST",
                admin.host,
                FORM,
                "/api/v1/users",
                body=urlencode(
                    {"email": email, "password": PASSWORD, "full_name": "Synthetic New User"}
                ),
            )
            consecutive = consecutive + 1 if (response[0], observed) == (401, upstream) else 0
            return consecutive >= 3

        wait_until(serving, timeout=30)

    def account_email() -> dict[str, object]:
        payload = None

        def receive() -> bool:
            nonlocal payload
            method, _, body = events.channel.basic_get(QUEUE, auto_ack=False)
            if method is None:
                return False
            assert body is not None
            payload = json.loads(body)
            events.channel.basic_ack(method.delivery_tag)
            return True

        wait_until(receive, timeout=3)
        assert isinstance(payload, dict)
        return payload

    def create(upstream: str, *, web: bool = False) -> float:
        nonlocal sent, expected_requests
        since = int(time())
        path = ("/json" if web else "/api/v1") + "/users?client=website&extra=1"
        counter = counters[admin.id]
        before = counter.sample()
        start = perf_counter()
        response, observed = proxy.observe(
            "POST",
            admin.host,
            {**(admin.web if web else admin.basic), **FORM},
            path,
            body=urlencode(
                {"email": email, "password": PASSWORD, "full_name": "Synthetic New User"}
            ),
        )
        elapsed = (perf_counter() - start) * 1000
        assert (response[0], observed) == (200, upstream), (response[0], observed)
        expected_requests += 1
        counter.record_allowed(before, response, path)
        activity.expect(
            user_id=admin.id,
            client_id=client.id,
            query="create_user_backend",
            since=since,
            label=path,
        )
        user = new_users.get()
        assert Argon2PasswordHasher().verify(PASSWORD, user.password)
        body = json.loads(response[1])
        assert body.pop("user_id", None) == user.id
        assert body == {"result": "success", "msg": "", "ignored_parameters_unsupported": ["extra"]}
        assert user.tos_version == "-1" and user.default_language == "en"
        assert user.avatar_source == UserProfile.AVATAR_FROM_GRAVATAR
        assert list(
            OnboardingStep.objects.filter(user=user).values_list("onboarding_step", flat=True)
        ) == ["visibility_policy_banner"]
        groups = list(
            UserGroupMembership.objects.filter(user_profile=user)
            .order_by("user_group_id")
            .values_list("user_group__named_user_group__name", flat=True)
        )
        assert set(groups) == {"role:members", "role:fullmembers"}
        audits = [
            (int(row.event_type), row.extra_data, row.modified_user_group_id, row.acting_user_id)
            for row in RealmAuditLog.objects.filter(modified_user=user).order_by("id")
        ]
        assert [entry[0] for entry in audits] == [
            AuditLogEventType.USER_CREATED,
            AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_ADDED,
            AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_ADDED,
        ]
        sent = Message.objects.filter(
            id__in=UserMessage.objects.filter(user_profile=user).values("message_id"),
            sender=bot,
        )
        message = sent.get()
        assert UserMessage.objects.get(user_profile=user, message=message).flags.starred
        mail = account_email()
        assert mail.pop("to_user_ids") == [user.id]
        assert mail["template_prefix"] == "zerver/emails/account_registered"
        packets = [events.next() for _ in range(4)]
        assert [packet["event"]["type"] for packet in packets] == [
            "realm_user",
            "user_group",
            "user_group",
            "message",
        ]
        for packet in packets[:3]:
            packet["users"] = sorted(
                0 if person == user.id else person for person in packet["users"]
            )
        person = packets[0]["event"]["person"]
        person["user_id"] = 0
        person["date_joined"] = ""
        for packet in packets[1:3]:
            assert packet["event"]["user_ids"] == [user.id]
            packet["event"]["user_ids"] = [0]
        packet = packets[3]
        event = packet["event"]
        assert event["message"] == message.id
        event["message"] = 0
        for field in ("id", "timestamp", "recipient_id", "recipient_type_id"):
            event["message_dict"][field] = 0
        for participant in event["message_dict"]["display_recipient"]:
            if participant["id"] == user.id:
                participant["id"] = 0
        for participant in packet["users"]:
            if participant["id"] == user.id:
                participant["id"] = 0
        for name in (
            "online_push_user_ids",
            "dm_mention_email_disabled_user_ids",
            "dm_mention_push_disabled_user_ids",
        ):
            # Tornado decodes these recipient classifications back into sets.
            event[name] = sorted(
                0 if participant == user.id else participant for participant in event[name]
            )
        snapshots.extend(
            (
                body,
                groups,
                audits,
                message.content,
                message.rendered_content,
                mail,
                packets,
                (message.has_attachment, message.has_image, message.has_link),
            )
        )
        events.assert_empty()
        activity.assert_empty()
        assert counters[member.id].sample().arrival is None
        return elapsed

    def reset() -> None:
        group_ids = list(sent.values_list("recipient__type_id", flat=True))
        recipient_ids = list(sent.values_list("recipient_id", flat=True))
        sent.delete()
        Recipient.objects.filter(id__in=recipient_ids).delete()
        DirectMessageGroup.objects.filter(id__in=group_ids).delete()
        RealmAuditLog.objects.filter(modified_user__in=new_users).delete()
        new_users.delete()

    def reject_without_permission(upstream: str) -> None:
        path = "/json/users?client=website"
        actor.update(can_create_users=False)
        cache_delete(user_profile_by_id_cache_key(admin.id))
        counter = counters[admin.id]
        before = counter.sample()
        since = int(time())
        response, observed = proxy.observe(
            "POST",
            admin.host,
            {**admin.web, **FORM},
            path,
            body=urlencode(
                {"email": email, "password": PASSWORD, "full_name": "Synthetic New User"}
            ),
        )
        assert observed == f"{upstream} : {proxy.django_address}", observed
        counter.record_allowed(before, response, path, status=400)
        assert json.loads(response[1])["msg"] == "User not authorized to create users"
        activity.expect(
            user_id=admin.id,
            client_id=client.id,
            query="create_user_backend",
            since=since,
            label=path,
        )
        assert not new_users.exists()
        events.assert_empty()
        activity.assert_empty()
        assert events.channel.queue_declare(QUEUE, passive=True).method.message_count == 0
        actor.update(can_create_users=True)
        cache_delete(user_profile_by_id_cache_key(admin.id))

    try:
        all_streams.delete()
        onboarding.delete()
        realm_row.update(**updates)
        defaults.update(email_address_visibility=UserProfile.EMAIL_ADDRESS_VISIBILITY_EVERYONE)
        actor.update(can_create_users=True)
        cache_delete(user_profile_by_id_cache_key(admin.id))
        ready(proxy.django_address)
        times = []
        for web in (False, True):
            times.append(create(proxy.django_address, web=web))
            reset()
        reference = snapshots.copy()
        snapshots.clear()
        with rust_http_service(environment) as port:
            upstream = f"127.0.0.1:{port}"
            proxy.enable_routes((ROUTES,), port, upstreams_per_route=2)
            ready(upstream)
            rust_samples = []
            for web in (False, True):
                rust_samples.append(create(upstream, web=web))
                reset()
            assert snapshots == reference, [
                (i, actual, expected)
                for i, (actual, expected) in enumerate(zip(snapshots, reference, strict=True))
                if actual != expected
            ]
            reject_without_permission(upstream)
            proxy.disable_route(ROUTES)
            ready(proxy.django_address)
            create(proxy.django_address)
        counters[admin.id].verify_total(expected_requests + 1)
        print(
            f"{expected_requests} TLS account creations with group events, registration email and welcome message"
        )
        print(
            f"Median account creation: Django {median(times):.2f} ms, Rust {median(rust_samples):.2f} ms"
        )
    finally:
        reset()
        all_streams.bulk_create(old_streams)
        onboarding.bulk_create(old_onboarding)
        realm_row.update(**initial_settings)
        defaults.update(**before_defaults)
        actor.update(can_create_users=can_create)
        cache_delete(user_profile_by_id_cache_key(admin.id))

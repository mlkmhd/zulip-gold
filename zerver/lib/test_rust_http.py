import os
import re
import select
import subprocess
from collections.abc import Iterator
from contextlib import contextmanager
from http.client import HTTPConnection, HTTPSConnection
from ssl import SSLContext
from urllib.parse import urlsplit

from django.conf import settings
from django.db import connection
from psycopg2.extensions import make_dsn


@contextmanager
def rust_http_service(
    extra_env: dict[str, str], *, database_application_name: str | None = None
) -> Iterator[int]:
    db = connection.settings_dict
    database = make_dsn(
        dbname=db["NAME"],
        host=db["HOST"],
        user=db["USER"],
        password=db["PASSWORD"],
        port=db["PORT"] or None,
        application_name=database_application_name,
    )
    external_host = urlsplit("//" + settings.EXTERNAL_HOST).hostname
    assert external_host is not None
    env = os.environ.copy()
    env.pop("ZULIP_RUST_REDIS_URL", None)
    env.pop("ZULIP_RUST_AMQP_URL", None)
    env.pop("ZULIP_RUST_TORNADO_ROUTING_FILE", None)
    env.pop("ZULIP_RUST_ALERT_WORD_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_LINKIFIER_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_ALERT_WORD_LOWERCASE_FILE", None)
    env.pop("ZULIP_RUST_ALERT_WORD_POSTS", None)
    env.pop("ZULIP_RUST_DRAFT_DELETES", None)
    env.pop("ZULIP_RUST_DRAFT_POSTS", None)
    env.pop("ZULIP_RUST_DRAFT_PATCHES", None)
    env.pop("ZULIP_RUST_CROSS_REALM_BOT_EMAILS", None)
    env.pop("ZULIP_RUST_DM_PIN_WRITES", None)
    env.pop("ZULIP_RUST_USER_TOPIC_WRITES", None)
    env.pop("ZULIP_RUST_USER_STATUS_WRITES", None)
    env.pop("ZULIP_RUST_CHANNEL_FOLDER_WRITES", None)
    env.pop("ZULIP_RUST_MESSAGE_RENDER", None)
    env.pop("ZULIP_RUST_MESSAGE_HISTORY", None)
    env.pop("ZULIP_RUST_MESSAGE_READ_ONE", None)
    env.pop("ZULIP_RUST_MESSAGE_CONTENT_WRITES", None)
    env.pop("ZULIP_RUST_MESSAGE_DELETE_MOBILE_SHARDS", None)
    env.pop("ZULIP_RUST_OWN_SUBSCRIPTION_WRITE_LIMIT", None)
    env.pop("ZULIP_RUST_MESSAGE_NARROW_MATCHES", None)
    env.pop("ZULIP_RUST_MESSAGE_FETCH_READ", None)
    env.pop("ZULIP_RUST_SUMMARY_CONFIG", None)
    env.pop("ZULIP_RUST_SUMMARY_API_KEY", None)
    env.pop("ZULIP_RUST_SELF_HOSTED_BILLING_WITHOUT_BOUNCER", None)
    env.pop("ZULIP_RUST_SELF_HOSTED_BILLING_REDIRECT_WITHOUT_2FA", None)
    env.pop("ZULIP_RUST_MESSAGE_SEND_CACHE", None)
    env.pop("ZULIP_RUST_WELCOME_BOT_EMAIL", None)
    env.pop("ZULIP_RUST_MESSAGE_REPORT_BOT_EMAIL", None)
    env.pop("ZULIP_RUST_CHANNEL_EMAIL_GATEWAY", None)
    env.pop("ZULIP_RUST_BOT_READS", None)
    env.pop("ZULIP_RUST_PROFILE_FIELD_WRITES", None)
    env.pop("ZULIP_RUST_PROFILE_DATA_WRITES", None)
    env.pop("ZULIP_RUST_REALM_EMOJI_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_TYPING_CHANNEL_LIMIT", None)
    env.pop("ZULIP_RUST_SUBSCRIPTION_WRITES", None)
    env.pop("ZULIP_RUST_INVITATION_WRITES", None)
    env.pop("ZULIP_RUST_MULTIUSE_INVITE_DEFAULT_MINUTES", None)
    env.pop("ZULIP_RUST_MESSAGE_FLAG_WRITES", None)
    env.pop("ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS", None)
    env.pop("ZULIP_RUST_USER_SETTINGS_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_API_KEY_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_MUTED_USER_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_MESSAGE_INTERACTION_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_DEFAULT_CHANNEL_WRITES", None)
    env.pop("ZULIP_RUST_PRESENCE_WRITE_CONFIG", None)
    env.pop("ZULIP_RUST_USER_STATUS_EMOJI_CODES_FILE", None)
    env.pop("ZULIP_RUST_REMINDER_DELETES", None)
    env.pop("ZULIP_RUST_REMINDER_NOTE_LIMIT", None)
    env.pop("ZULIP_RUST_SCHEDULED_MESSAGE_DELETES", None)
    env.pop("ZULIP_RUST_SCHEDULED_MESSAGE_RESCHEDULES", None)
    env.pop("ZULIP_RUST_SCHEDULED_DIRECT_WRITES", None)
    env.pop("ZULIP_RUST_SCHEDULED_BOT_ALERTS", None)
    env.pop("ZULIP_RUST_SCHEDULED_CHANNEL_WRITES", None)
    env.pop("ZULIP_RUST_SCHEDULED_REALM_URLS", None)
    env.pop("ZULIP_RUST_SCHEDULED_EMOJI_CODES_FILE", None)
    env.pop("ZULIP_RUST_SCHEDULED_INLINE_IMAGE_PREVIEW", None)
    env.pop("ZULIP_RUST_SCHEDULED_VIDEO_PROXY_CONFIG", None)
    env.pop("ZULIP_RUST_BOT_STORAGE_DELETES", None)
    env.pop("ZULIP_RUST_BOT_STORAGE_UPDATES", None)
    env.pop("ZULIP_RUST_NAVIGATION_VIEW_POSTS", None)
    env.pop("ZULIP_RUST_NAVIGATION_VIEW_DETAILS", None)
    env.pop("ZULIP_RUST_DJANGO_SECRET_KEY_FILE", None)
    env.pop("ZULIP_RUST_EMOJI_URL_BASE", None)
    env.pop("ZULIP_RUST_REALM_ASSET_POLICY", None)
    env.pop("ZULIP_RUST_REALM_ASSET_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_USER_NAME_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_AVATAR_RESET_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_AVATAR_UPLOAD_CONFIG", None)
    env.pop("ZULIP_RUST_CHANNEL_ICON_UPLOAD_CONFIG", None)
    env.pop("ZULIP_RUST_REALM_EMOJI_UPLOAD_CONFIG", None)
    env.pop("ZULIP_RUST_REALM_ASSET_UPLOAD_CONFIG", None)
    env.pop("ZULIP_RUST_AVATAR_UPLOAD_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_REALM_SETTINGS_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_BOT_SETTINGS_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_INVITE_RESEND_POLICY", None)
    env.pop("ZULIP_RUST_USER_REACTIVATE_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_USER_DEACTIVATE_CACHE_MANIFEST", None)
    env.pop("ZULIP_RUST_BIGBLUEBUTTON_LINKS", None)
    env.pop("ZULIP_RUST_VIDEO_CALL_CONFIG", None)
    env.pop("ZULIP_RUST_EVENT_REGISTER_CONFIG", None)
    env.pop("ZULIP_RUST_REALM_DEACTIVATE_CONFIG", None)
    env.pop("ZULIP_RUST_ONBOARDING_WRITE_CONFIG", None)
    env.pop("ZULIP_RUST_OAUTH_VIDEO_CALL_CONFIG", None)
    env.pop("ZULIP_RUST_PUSH_TEST_CONFIG", None)
    env.pop("ZULIP_RUST_E2EE_PUSH_TEST_CONFIG", None)
    env.pop("ZULIP_RUST_DEV_USER_LIST_CONFIG", None)
    env.pop("ZULIP_RUST_API_JWT_CONFIG", None)
    env.pop("ZULIP_RUST_PASSWORD_API_KEY_CONFIG", None)
    env.pop("ZULIP_RUST_DEV_API_KEY_CONFIG", None)
    env.pop("ZULIP_RUST_USER_CREATE_CONFIG", None)
    env.pop("ZULIP_RUST_BOT_CREATE_CONFIG", None)
    env.pop("ZULIP_RUST_REMOTE_PUSH_REGISTRATION_CONFIG", None)
    env.pop("ZULIP_RUST_USER_DEACTIVATE_SESSION_CACHE_PREFIX", None)
    env.pop("ZULIP_RUST_AVATAR_CHANGES_DISABLED", None)
    env.pop("ZULIP_RUST_LOCAL_EXPORT_ORIGINS", None)
    env.pop("ZULIP_RUST_REALM_DOMAIN_WRITES", None)
    env.pop("ZULIP_RUST_REALM_USER_DEFAULT_WRITES", None)
    env.pop("ZULIP_RUST_DEVICE_WRITES", None)
    env.pop("ZULIP_RUST_LOCAL_PUSH_TOKEN_WRITES", None)
    env.pop("ZULIP_RUST_PUSH_REGISTRATION_MOBILE_SHARDS", None)
    env.pop("ZULIP_RUST_GROUP_METADATA_WRITES", None)
    env.pop("ZULIP_RUST_GROUP_SUBGROUPS_WRITES", None)
    env.pop("ZULIP_RUST_GROUP_DEACTIVATE_WRITES", None)
    env.pop("ZULIP_RUST_GROUP_CREATE_WRITES", None)
    env.pop("ZULIP_RUST_CHANNEL_CREATE_WRITES", None)
    env.pop("ZULIP_RUST_CHANNEL_MUTATION_WRITES", None)
    env.pop("ZULIP_RUST_ATTACHMENT_URLS", None)
    env.pop("ZULIP_RUST_THUMBNAIL_READINESS_CONFIG", None)
    env.pop("ZULIP_RUST_REALM_EXPORT_QUEUE", None)
    env.pop("ZULIP_RUST_LOCAL_EXPORT_DELETE_ROOT", None)
    env.pop("ZULIP_RUST_ATTACHMENT_DELETE_CONFIG", None)
    env.pop("ZULIP_RUST_ATTACHMENT_UPLOAD_CONFIG", None)
    env.pop("ZULIP_RUST_GROUP_MEMBERSHIP_WRITES", None)
    env.pop("ZULIP_RUST_REALM_PLAYGROUND_WRITES", None)
    env.pop("ZULIP_RUST_USER_GROUP_READ_PILOT", None)
    env.pop("ZULIP_RUST_USER_GROUP_DETAIL_READ_PILOT", None)
    env.pop("ZULIP_RUST_CLIENT_IP_SOURCE", None)
    env.pop("ZULIP_RUST_DEBUG_RATE_LIMITING", None)
    env.pop("ZULIP_RUST_SAVED_SNIPPET_WRITES", None)
    env.pop("ZULIP_RUST_WEB_POST_SCHEME", None)
    with subprocess.Popen(
        [os.environ["ZULIP_RUST_HTTP_BIN"], "127.0.0.1:0"],
        stderr=subprocess.PIPE,
        text=True,
        env={
            **env,
            "ZULIP_RUST_DATABASE_URL": database,
            "ZULIP_RUST_EXTERNAL_HOST": external_host,
            **extra_env,
        },
    ) as rust:
        assert rust.stderr is not None
        try:
            ready, _, _ = select.select([rust.stderr], [], [], 10)
            assert ready, "Rust HTTP service did not start"
            startup = rust.stderr.readline()
            address = re.fullmatch(r"Zulip HTTP listening on 127\.0\.0\.1:(\d+)\n", startup)
            assert address is not None, f"Rust HTTP service failed to bind: {startup.strip()}"
            yield int(address[1])
        finally:
            rust.terminate()
            try:
                rust.wait(timeout=5)
            except subprocess.TimeoutExpired:
                rust.kill()


def request_test_http(
    port: int,
    method: str,
    host: str,
    headers: dict[str, str],
    path: str,
    *,
    body: bytes | str | None = None,
    timeout: float = 5,
    include_date: bool = False,
    tls_context: SSLContext | None = None,
    extra_response_headers: tuple[str, ...] = (),
) -> tuple[int, bytes, dict[str, str | None], str | None]:
    client = (
        HTTPConnection("127.0.0.1", port, timeout=timeout)
        if tls_context is None
        else HTTPSConnection("127.0.0.1", port, timeout=timeout, context=tls_context)
    )
    try:
        client.request(
            method,
            path,
            body=body,
            headers={
                "Host": host,
                "User-Agent": "ZulipMobile/1.0",
                "X-Real-IP": "192.0.2.1",
                **headers,
            },
        )
        response = client.getresponse()
        compared_headers: tuple[str, ...] = (
            "Content-Type",
            "Content-Length",
            "Content-Language",
            "Vary",
            "Cache-Control",
            "WWW-Authenticate",
            "Location",
            "X-RateLimit-Limit",
            "X-RateLimit-Remaining",
            "X-RateLimit-Reset",
            "Retry-After",
            "Set-Cookie",
        )
        if include_date:
            compared_headers += ("Date",)
        compared_headers += extra_response_headers
        return (
            response.status,
            response.read(),
            {name: response.getheader(name) for name in compared_headers},
            response.getheader("Expires"),
        )
    finally:
        client.close()

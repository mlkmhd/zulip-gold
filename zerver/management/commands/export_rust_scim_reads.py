from hashlib import sha256
from pathlib import Path
from tempfile import NamedTemporaryFile
from urllib.parse import urlsplit

import orjson
from django.conf import settings
from django.contrib.sessions.backends.cached_db import KEY_PREFIX
from django.contrib.staticfiles.storage import staticfiles_storage
from django.core.management.base import CommandError, CommandParser
from django.http.request import validate_host
from typing_extensions import override

from zerver.lib.avatar import get_avatar_for_inaccessible_user
from zerver.lib.management import ZulipBaseCommand
from zerver.lib.push_notifications import uses_notification_bouncer
from zerver.lib.subdomains import get_subdomain_from_hostname
from zerver.lib.thumbnail import MEDIUM_AVATAR_SIZE
from zerver.models import Realm
from zerver.models.realms import InvalidFakeEmailDomainError, get_fake_email_domain
from zerver.models.users import is_cross_realm_bot_email


class Command(ZulipBaseCommand):
    help = "Export the policy for a realm's standalone Rust SCIM reader."

    @override
    def add_arguments(self, parser: CommandParser) -> None:
        parser.add_argument("output", type=Path, help="Private destination JSON file")
        parser.add_argument("realm", help="Organization subdomain")
        parser.add_argument(
            "--custom-profile-field-reads",
            action="store_true",
            help="Include the configured custom profile fields in staged user responses.",
        )
        parser.add_argument(
            "--custom-profile-field-writes",
            action="store_true",
            help="Include the notification bot for staged custom profile updates.",
        )
        parser.add_argument(
            "--user-creation",
            action="store_true",
            help="Include the policy for staged account creation.",
        )
        parser.add_argument(
            "--user-reactivation",
            action="store_true",
            help="Include the policy for staged account reactivation.",
        )
        parser.add_argument(
            "--user-role-changes",
            action="store_true",
            help="Include the policy for staged user role changes.",
        )
        parser.add_argument(
            "--user-role-notifications",
            action="store_true",
            help="Include the notification bot for staged active-account role changes.",
        )
        parser.add_argument(
            "--user-name-notifications",
            action="store_true",
            help="Include the notification bot for staged active-account name changes.",
        )
        parser.add_argument(
            "--user-deactivation",
            action="store_true",
            help="Include the policy for staged account deactivation.",
        )
        parser.add_argument(
            "--user-email-avatar-updates",
            action="store_true",
            help="Include the avatar presentation policy for staged email changes.",
        )

    @override
    def handle(self, *args: object, **options: object) -> None:
        output = options["output"]
        subdomain = options["realm"]
        assert isinstance(output, Path)
        assert isinstance(subdomain, str)
        realm = Realm.objects.filter(string_id=subdomain, deactivated=False).first()
        config = settings.SCIM_CONFIG.get(subdomain)
        if realm is None or config is None:
            raise CommandError("An active SCIM organization is required")

        provider = settings.SCIM_SERVICE_PROVIDER
        expected = {
            "USER_ADAPTER": "zerver.lib.scim.ZulipSCIMUser",
            "GROUP_ADAPTER": "zerver.lib.scim.ZulipSCIMGroup",
            "GROUP_MODEL": "zerver.models.groups.NamedUserGroup",
            "GET_EXTRA_MODEL_FILTER_KWARGS_GETTER": "zerver.lib.scim.get_extra_model_filter_kwargs_getter",
            "BASE_LOCATION_GETTER": "zerver.lib.scim.base_scim_location_getter",
            "AUTH_CHECK_MIDDLEWARE": "zerver.middleware.ZulipSCIMAuthCheckMiddleware",
        }
        overrides = {
            "USER_MODEL_GETTER",
            "GET_OBJECT_POST_PROCESSOR_GETTER",
            "GET_EXTRA_MODEL_EXCLUDE_KWARGS_GETTER",
        }
        custom_fields = config.get("custom_profile_field_map", {})
        if (
            any(provider.get(key) != value for key, value in expected.items())
            or not overrides.isdisjoint(provider)
            or (custom_fields and not options["custom_profile_field_reads"])
            or settings.AUTH_USER_MODEL != "zerver.UserProfile"
            or settings.USE_X_FORWARDED_HOST
            or settings.FORCE_SCRIPT_NAME is not None
            or not settings.USE_TZ
        ):
            raise CommandError("Rust SCIM reads require the standard resource and host settings")

        url = urlsplit(realm.url)
        if (
            url.scheme != "https"
            or url.hostname is None
            or not validate_host(url.hostname, settings.ALLOWED_HOSTS)
            or get_subdomain_from_hostname(url.netloc) != realm.string_id
            or realm.string_id
            in {settings.SOCIAL_AUTH_SUBDOMAIN, settings.SELF_HOSTING_MANAGEMENT_SUBDOMAIN}
        ):
            raise CommandError("A canonical HTTPS SCIM organization host is required")

        token = config.get("bearer_token")
        client = config.get("scim_client_name")
        formatted = config.get("name_formatted_included")
        if (
            not token
            or not token.isascii()
            or not token.isprintable()
            or token.strip() != token
            or not client
            or not client.isprintable()
            or not isinstance(formatted, bool)
        ):
            raise CommandError("SCIM requires an ASCII bearer token, client name, and name format")

        policy: dict[str, object] = {
            "origin": realm.url,
            "realm_id": realm.id,
            "realm_uuid": str(realm.uuid),
            "realm_subdomain": realm.string_id,
            "client_name": client,
            "authorization_digest": list(sha256(f"Bearer {token}".encode("ascii")).digest()),
            "name_formatted": formatted,
        }
        if custom_fields:
            names = {"schemas", "id", "username", "name", "displayname", "active", "role", "meta"}
            for field, attribute in custom_fields.items():
                if not field or not attribute or attribute.lower() in names:
                    raise CommandError("Rust SCIM reads require distinct custom attribute names")
                names.add(attribute.lower())
            policy["custom_profile_fields"] = custom_fields
        if options["custom_profile_field_writes"]:
            if not custom_fields or not is_cross_realm_bot_email(settings.NOTIFICATION_BOT):
                raise CommandError(
                    "Rust SCIM custom profile updates require a field mapping and a cross-realm notification bot"
                )
            policy["custom_profile_notification_bot"] = settings.NOTIFICATION_BOT
            policy["custom_profile_field_order"] = list(custom_fields.values())
        if options["user_email_avatar_updates"]:
            if settings.GRAVATAR_REALM_OVERRIDE.get(realm.id, settings.ENABLE_GRAVATAR):
                policy["user_email_avatar"] = {
                    "kind": "gravatar",
                    "medium_size": MEDIUM_AVATAR_SIZE,
                }
            else:
                default_url = settings.DEFAULT_AVATAR_URI
                if default_url is None:
                    default_url = staticfiles_storage.url("images/default-avatar.png")
                policy["user_email_avatar"] = {"kind": "default", "url": default_url}
        if options["user_creation"]:
            if (
                settings.BILLING_ENABLED
                or uses_notification_bouncer()
                or set(settings.EXTRA_INSTALLED_APPS) - {"analytics", "corporate", "zilencer"}
            ):
                raise CommandError(
                    "Rust SCIM user creation requires standard application, billing, and notification settings"
                )
            policy["user_creation"] = True
            try:
                fake_email_domain = get_fake_email_domain(realm.host)
            except InvalidFakeEmailDomainError:
                pass
            else:
                policy["restricted_user_profile"] = {
                    "email_domain": fake_email_domain,
                    "avatar_url": get_avatar_for_inaccessible_user(),
                }
            if config.get("create_guests_without_streams") is True:
                policy["create_guests_without_streams"] = True
        if options["user_reactivation"]:
            if settings.BILLING_ENABLED or uses_notification_bouncer():
                raise CommandError(
                    "Rust SCIM user reactivation requires billing and the notification bouncer to be disabled"
                )
            policy["user_reactivation"] = True
        if options["user_role_changes"]:
            if settings.BILLING_ENABLED or uses_notification_bouncer():
                raise CommandError(
                    "Rust SCIM role changes require billing and the notification bouncer to be disabled"
                )
            policy["user_role_changes"] = True
        if options["user_role_notifications"]:
            if not options["user_role_changes"] or not is_cross_realm_bot_email(
                settings.NOTIFICATION_BOT
            ):
                raise CommandError(
                    "Rust SCIM role notifications require role changes and a cross-realm notification bot"
                )
            policy["role_notification_bot"] = settings.NOTIFICATION_BOT
        if options["user_name_notifications"]:
            if not is_cross_realm_bot_email(settings.NOTIFICATION_BOT):
                raise CommandError(
                    "Rust SCIM name notifications require a cross-realm notification bot"
                )
            policy["name_notification_bot"] = settings.NOTIFICATION_BOT
        if options["user_deactivation"]:
            cached_sessions = settings.SESSION_ENGINE == "zerver.lib.safe_session_cached_db"
            if (
                settings.BILLING_ENABLED
                or uses_notification_bouncer()
                or not (
                    cached_sessions
                    or settings.SESSION_ENGINE == "django.contrib.sessions.backends.db"
                )
                or settings.SESSION_SERIALIZER
                != "django.contrib.sessions.serializers.JSONSerializer"
                or settings.SECRET_KEY_FALLBACKS
            ):
                raise CommandError(
                    "Rust SCIM user deactivation requires standard database sessions, a single signing key, "
                    "and billing and the notification bouncer to be disabled"
                )
            policy["user_deactivation"] = {
                "session_cache_key_prefix": KEY_PREFIX if cached_sessions else None,
            }
        exported = orjson.dumps(policy, option=orjson.OPT_APPEND_NEWLINE)
        if len(exported) > 4096:
            raise CommandError("The SCIM read policy exceeds 4096 bytes")

        staged: Path | None = None
        try:
            with NamedTemporaryFile(dir=output.parent, delete=False) as temporary:
                staged = Path(temporary.name)
                temporary.write(exported)
            staged.replace(output)
        except OSError as exc:
            raise CommandError(f"Unable to write the SCIM read policy: {exc}") from exc
        finally:
            if staged is not None:
                staged.unlink(missing_ok=True)

import os
from ipaddress import ip_address
from pathlib import Path
from tempfile import NamedTemporaryFile
from urllib.parse import urlsplit

import orjson
from django.conf import settings
from django.contrib.auth.hashers import Argon2PasswordHasher, get_hasher
from django.core.cache import caches
from django.core.cache.backends.base import default_key_func
from django.core.management.base import CommandError, CommandParser
from django.http.request import validate_host
from django.urls import Resolver404, resolve
from django.utils import translation
from typing_extensions import override

from zerver.lib.management import ZulipBaseCommand
from zerver.lib.safe_session_cached_db import SessionStore
from zerver.lib.subdomains import get_subdomain_from_hostname
from zerver.models import Realm


def session_cache_config() -> dict[str, str] | None:
    if settings.SESSION_ENGINE == "django.contrib.sessions.backends.db":
        return None
    if settings.SESSION_ENGINE != "zerver.lib.safe_session_cached_db":
        raise CommandError("Browser sign-in requires database-backed sessions")
    alias = settings.SESSION_CACHE_ALIAS
    config = settings.CACHES.get(alias, {})
    location = config.get("LOCATION")
    options = config.get("OPTIONS", {})
    if (
        config.get("BACKEND")
        not in {
            "zerver.lib.singleton_bmemcached.SingletonBMemcached",
            "django_bmemcached.memcached.BMemcached",
        }
        or not isinstance(location, str)
        or not isinstance(options, dict)
        or options.get("username", config.get("USERNAME", os.environ.get("MEMCACHE_USERNAME")))
        or options.get("password", config.get("PASSWORD", os.environ.get("MEMCACHE_PASSWORD")))
        or options.get("pickler") is not None
        or options.get("unpickler") is not None
    ):
        raise CommandError("Browser sign-in requires unauthenticated local session Memcached")
    try:
        endpoint = urlsplit(f"//{location}")
        address = ip_address(endpoint.hostname or "")
        port = endpoint.port
    except ValueError as exc:
        raise CommandError(
            "Expected a numeric loopback session Memcached address and port"
        ) from exc
    if (
        endpoint.netloc != location
        or endpoint.username is not None
        or not address.is_loopback
        or not port
    ):
        raise CommandError("Expected a numeric loopback session Memcached address and port")
    backend = caches[alias]
    if backend.key_func is not default_key_func:
        raise CommandError("Browser sign-in requires Django's default session cache key function")
    return {"address": location, "key_prefix": backend.make_key(SessionStore.cache_key_prefix)}


class Command(ZulipBaseCommand):
    help = "Export the policy for staged browser sign-in."

    @override
    def add_arguments(self, parser: CommandParser) -> None:
        parser.add_argument("output", type=Path, help="Private destination JSON file")
        parser.add_argument("realm", help="Organization subdomain")
        parser.add_argument("cache_manifest", type=Path, help="Rust profile cache configuration")
        mode = parser.add_mutually_exclusive_group()
        mode.add_argument("--jwt", action="store_true", help="Export the browser JWT policy")
        mode.add_argument(
            "--handoff", action="store_true", help="Export the browser login handoff policy"
        )
        parser.add_argument(
            "--language", action="append", default=[], help="Exact staged language code"
        )

    @override
    def handle(self, *args: object, **options: object) -> None:
        output, subdomain, cache = options["output"], options["realm"], options["cache_manifest"]
        assert isinstance(output, Path)
        assert isinstance(subdomain, str)
        assert isinstance(cache, Path)
        languages = options["language"]
        assert isinstance(languages, list)
        if (options["jwt"] or options["handoff"]) and languages:
            raise CommandError("The staged external browser routes use the unprefixed path")
        for code in languages:
            assert isinstance(code, str)
            try:
                if translation.get_supported_language_variant(code) != code:
                    raise LookupError(code)
                with translation.override(code):
                    for path in ("accounts/login/", "login/"):
                        if resolve(f"/{code}/{path}").url_name != "login_page":
                            raise LookupError(code)
            except (LookupError, Resolver404) as exc:
                raise CommandError(f"Unsupported browser sign-in language: {code}") from exc
        realm = Realm.objects.filter(string_id=subdomain, deactivated=False).first()
        if realm is None or not subdomain or realm.default_language != "en":
            raise CommandError("An active organization subdomain is required")
        url = urlsplit(realm.url)
        if (
            url.scheme != "https"
            or url.hostname is None
            or not validate_host(url.hostname, settings.ALLOWED_HOSTS)
            or get_subdomain_from_hostname(url.netloc) != subdomain
            or subdomain
            in {settings.SOCIAL_AUTH_SUBDOMAIN, settings.SELF_HOSTING_MANAGEMENT_SUBDOMAIN}
        ):
            raise CommandError("Browser sign-in requires a canonical HTTPS organization host")

        email_auth = "zproject.backends.EmailAuthBackend"
        dummy_auth = "zproject.backends.ZulipDummyBackend"
        supported = {
            email_auth,
            dummy_auth,
            "zproject.backends.DevAuthBackend",
            "zproject.backends.GitHubAuthBackend",
            "zproject.backends.GoogleAuthBackend",
            "zproject.backends.SAMLAuthBackend",
            "zproject.backends.AzureADAuthBackend",
            "zproject.backends.GitLabAuthBackend",
            "zproject.backends.AppleAuthBackend",
            "zproject.backends.GenericOpenIdConnectBackend",
            "zproject.backends.DiscordAuthBackend",
        }
        if (
            set(settings.AUTHENTICATION_BACKENDS) - supported
            or set(settings.EXTRA_INSTALLED_APPS) - {"analytics", "corporate", "zilencer"}
            or settings.CUSTOM_AUTHENTICATION_WRAPPER_FUNCTION is not None
            or settings.TWO_FACTOR_AUTHENTICATION_ENABLED
        ):
            raise CommandError("Browser sign-in requires standard authentication")
        authentication: dict[str, object]
        if options["handoff"]:
            if dummy_auth not in settings.AUTHENTICATION_BACKENDS or not settings.USING_RABBITMQ:
                raise CommandError(
                    "Browser sign-in handoff requires the dummy backend and RabbitMQ"
                )
            authentication = {"handoff": True, "send_login_emails": settings.SEND_LOGIN_EMAILS}
        elif options["jwt"]:
            jwt_key_settings = settings.JWT_AUTH_KEYS.get(subdomain)
            key = jwt_key_settings.get("key") if jwt_key_settings is not None else None
            if (
                dummy_auth not in settings.AUTHENTICATION_BACKENDS
                or not settings.USING_RABBITMQ
                or jwt_key_settings is None
                or jwt_key_settings.get("algorithms") != ["HS256"]
                or not isinstance(key, str)
                or not key
            ):
                raise CommandError(
                    "Browser JWT sign-in requires HS256, the dummy backend and RabbitMQ"
                )
            authentication = {"jwt_key": key, "send_login_emails": settings.SEND_LOGIN_EMAILS}
        else:
            hasher = get_hasher()
            if (
                email_auth not in settings.AUTHENTICATION_BACKENDS
                or not settings.RATE_LIMITING
                or not settings.RATE_LIMITING_AUTHENTICATE
                or type(hasher) is not Argon2PasswordHasher
                or (hasher.memory_cost, hasher.time_cost, hasher.parallelism) != (102400, 2, 8)
            ):
                raise CommandError(
                    "Browser sign-in requires standard email authentication and rate limits"
                )
            authentication = {
                "languages": sorted(set(languages)),
                "password": {
                    "email_authentication": True,
                    "custom_authentication_wrapper": False,
                    "ldap_authentication": False,
                    "default_argon2_hasher": True,
                    "rate_limit_authenticate": True,
                    "rate_limiting": True,
                    "send_login_emails": settings.SEND_LOGIN_EMAILS,
                    "rules": settings.RATE_LIMITING_RULES["authenticate_by_username"],
                },
            }
        if (
            settings.AUTH_USER_MODEL != "zerver.UserProfile"
            or settings.DATABASE_ROUTERS
            or settings.USE_X_FORWARDED_HOST
            or settings.FORCE_SCRIPT_NAME is not None
            or settings.SESSION_SERIALIZER != "django.contrib.sessions.serializers.JSONSerializer"
            or settings.SECRET_KEY_FALLBACKS
            or settings.SESSION_EXPIRE_AT_BROWSER_CLOSE
            or settings.LOGIN_REDIRECT_URL != "/"
            or not 0 < settings.SESSION_COOKIE_AGE <= 2**32 - 1
            or not settings.SESSION_COOKIE_HTTPONLY
            or not settings.CSRF_COOKIE_HTTPONLY
            or settings.CSRF_USE_SESSIONS
            or settings.CSRF_HEADER_NAME != "HTTP_X_CSRFTOKEN"
            or settings.CSRF_COOKIE_AGE != 31_449_600
            or settings.SESSION_COOKIE_DOMAIN is not None
            or settings.CSRF_COOKIE_DOMAIN is not None
            or settings.SESSION_COOKIE_PATH != "/"
            or settings.CSRF_COOKIE_PATH != "/"
            or settings.SESSION_COOKIE_SAMESITE != "Lax"
            or settings.CSRF_COOKIE_SAMESITE != "Lax"
            or settings.SESSION_COOKIE_NAME.startswith(("__Host-", "__Secure-"))
            != settings.SESSION_COOKIE_SECURE
            or settings.CSRF_COOKIE_NAME.startswith(("__Host-", "__Secure-"))
            != settings.CSRF_COOKIE_SECURE
        ):
            raise CommandError("Browser sign-in requires compatible database sessions and cookies")
        policy = {
            "origin": realm.url,
            "realm_id": realm.id,
            "realm_subdomain": subdomain,
            "session_age": settings.SESSION_COOKIE_AGE,
            "session_cookie_name": settings.SESSION_COOKIE_NAME,
            "csrf_cookie_name": settings.CSRF_COOKIE_NAME,
            "cache_manifest": str(cache.absolute()),
            "session_cache": session_cache_config(),
            **authentication,
        }
        staged: Path | None = None
        try:
            with NamedTemporaryFile(dir=output.parent, delete=False) as temporary:
                staged = Path(temporary.name)
                temporary.write(orjson.dumps(policy, option=orjson.OPT_APPEND_NEWLINE))
            staged.replace(output)
        except OSError as exc:
            raise CommandError(f"Unable to write the browser sign-in policy: {exc}") from exc
        finally:
            if staged is not None:
                staged.unlink(missing_ok=True)

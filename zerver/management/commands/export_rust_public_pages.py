import re
from pathlib import Path
from tempfile import NamedTemporaryFile
from time import time
from typing import TYPE_CHECKING
from unittest.mock import patch
from urllib.parse import urlsplit

import orjson
from django.conf import settings
from django.core.management.base import CommandError, CommandParser
from django.db import connection
from django.http.request import validate_host
from django.test import Client
from django.utils.http import parse_http_date_safe
from typing_extensions import override

from zerver.lib.integrations import CATEGORIES
from zerver.lib.management import ZulipBaseCommand
from zerver.lib.subdomains import get_subdomain_from_hostname
from zerver.models import PreregistrationUser, Realm
from zproject.backends import password_auth_enabled

if TYPE_CHECKING:
    from django.test.client import _MonkeyPatchedWSGIResponse as TestHttpResponse

SNAPSHOT_HEADERS = {
    "cache-control",
    "content-language",
    "content-security-policy",
    "content-type",
    "referrer-policy",
    "vary",
    "x-content-type-options",
    "x-frame-options",
}
MAX_SNAPSHOT_BYTES = 16 * 1024 * 1024
PLATFORMS = {"Unspecified": None, "Mozilla": "Mozilla/5.0"}
LOGIN_PATHS = ("/login/", "/accounts/login/")
ENTRY_PATHS = (*LOGIN_PATHS, "/register/", "/accounts/home/")
RECOVERY_FORM_PATHS = ("/accounts/password/reset/", "/accounts/find/", "/accounts/go/")
AUTH_PATHS = (*ENTRY_PATHS, *RECOVERY_FORM_PATHS)
RECOVERY_STATUS_PATHS = ("/accounts/password/reset/done/", "/accounts/password/done/")
RECOVERY_PATHS = (*RECOVERY_FORM_PATHS, *RECOVERY_STATUS_PATHS)
CREATION_PATHS = ("/new/", "/new/demo/")
ARTICLE_PATH = re.compile(r"/(?:api|policies|integrations)/[A-Za-z0-9_-]{1,100}")
SIGNUP_CONFIRMATION = "/accounts/do_confirm/{key}"
SIGNUP_SAMPLE_KEY = "zulipconfirmationsample2"
SIGNUP_KEY_SLOT = "{{ZULIP_SIGNUP_CONFIRMATION_KEY}}"
CSRF_SLOT = b' name="csrfmiddlewaretoken" value="{{ZULIP_CSRF_TOKEN}}"'
CSRF_FIELD = re.compile(rb' name="csrfmiddlewaretoken" value="([A-Za-z0-9]{64})"')


def render_page(host: str, language: str, path: str, platform: str) -> dict[str, object]:
    unprefixed_path = path.removeprefix(f"/{language}")
    localized = unprefixed_path != path and (
        unprefixed_path.startswith("/integrations/")
        or unprefixed_path in RECOVERY_PATHS
        or unprefixed_path in ENTRY_PATHS
        or unprefixed_path in CREATION_PATHS
    )
    headers = {"Host": host, "Accept-Language": language}
    user_agent = PLATFORMS[platform]
    if user_agent is not None:
        headers["User-Agent"] = user_agent
    response = Client().get(path, secure=True, headers=headers)
    # Creation forms also use Accept-Language to initialize the organization's language.
    repeat_headers = (
        {**headers, "Accept-Language": "*"}
        if localized and unprefixed_path not in CREATION_PATHS
        else headers
    )
    repeat = Client().get(path, secure=True, headers=repeat_headers)
    head = Client().head(path, secure=True, headers=headers)
    base_path = unprefixed_path if localized else path
    signup_confirmation = path == SIGNUP_CONFIRMATION.format(key=SIGNUP_SAMPLE_KEY)
    is_auth_page = signup_confirmation or base_path in (*AUTH_PATHS, *CREATION_PATHS)
    dynamic_headers = {"content-length"}
    if base_path in LOGIN_PATHS:
        dynamic_headers.add("expires")
    contents = response.content
    repeated = repeat.content
    if is_auth_page:
        contents = auth_page_content(response, base_path)
        repeated = auth_page_content(repeat, base_path)
        auth_page_content(head, base_path)
    stable_headers = response_headers(response)
    vary = response.headers.get("Vary")
    if localized:
        valid_vary = vary == "Cookie"
    else:
        valid_vary = vary == "Accept-Language, Cookie" or (
            is_auth_page and vary == "Cookie, Accept-Language"
        )
    if (
        response.status_code != 200
        or repeat.status_code != 200
        or head.status_code != 200
        or (not is_auth_page and (response.cookies or repeat.cookies or head.cookies))
        or not contents
        or contents != repeated
        or stable_headers != response_headers(repeat)
        or stable_headers != response_headers(head)
        or response.headers.get("Content-Type") != "text/html; charset=utf-8"
        or response.headers.get("Content-Language") != language
        or response.headers.get("Content-Length") != str(len(response.content))
        or response.headers.get("Content-Length") != repeat.headers.get("Content-Length")
        or response.headers.get("Content-Length") != head.headers.get("Content-Length")
        or not valid_vary
        or any(
            {name.lower() for name in result.headers} - SNAPSHOT_HEADERS - dynamic_headers
            for result in (response, repeat, head)
        )
    ):
        raise CommandError(
            f"{path} did not return a stable anonymous page in {language} for {platform}"
        )
    if signup_confirmation:
        sample = SIGNUP_SAMPLE_KEY.encode()
        key_field = f'value="{SIGNUP_SAMPLE_KEY}" name="key"'.encode()
        canonical_url = f'content="https://{host}{path}"'.encode()
        if (
            contents.count(sample) != 2
            or contents.count(key_field) != 1
            or contents.count(canonical_url) != 1
            or SIGNUP_KEY_SLOT.encode() in contents
        ):
            raise CommandError("The signup confirmation key slots did not match the Django page")
        contents = contents.replace(SIGNUP_SAMPLE_KEY.encode(), SIGNUP_KEY_SLOT.encode())
        path = SIGNUP_CONFIRMATION
    return {
        "path": path,
        "language": language,
        "platform": platform,
        "headers": stable_headers,
        "html": contents.decode("utf-8"),
    }


def response_headers(response: "TestHttpResponse") -> dict[str, str]:
    return {
        name.lower(): value
        for name, value in response.headers.items()
        if name.lower() in SNAPSHOT_HEADERS
    }


def auth_page_content(response: "TestHttpResponse", path: str) -> bytes:
    name = settings.CSRF_COOKIE_NAME
    cookie = response.cookies.get(name)
    login = path in LOGIN_PATHS
    expires = response.headers.get("Expires")
    if (
        cookie is None
        or set(response.cookies) != {name}
        or not re.fullmatch(r"[A-Za-z0-9]{32}", cookie.value)
        or {key for key, value in cookie.items() if value}
        != {"expires", "path", "max-age", "httponly", "secure", "samesite"}
        or cookie["path"] != "/"
        or str(cookie["max-age"]) != str(settings.CSRF_COOKIE_AGE)
        or cookie["samesite"] != settings.CSRF_COOKIE_SAMESITE
        or (expires is not None) != login
        or (expires is not None and abs((parse_http_date_safe(expires) or 0) - time()) > 10)
    ):
        raise CommandError(f"{path} did not return the supported anonymous CSRF cookie and headers")
    if not response.content:
        return b""
    tokens = CSRF_FIELD.findall(response.content)
    contents, count = CSRF_FIELD.subn(CSRF_SLOT, response.content)
    if (
        CSRF_SLOT in response.content
        or count != (2 if login else 1)
        or cookie.value.encode() in contents
        or any(token in contents for token in tokens)
    ):
        raise CommandError(f"{path} did not return the supported anonymous CSRF fields")
    return contents


class Command(ZulipBaseCommand):
    help = "Export public pages for the standalone Rust listener."

    @override
    def add_arguments(self, parser: CommandParser) -> None:
        parser.add_argument("output", type=Path, help="Private destination JSON file")
        parser.add_argument("realm", help="Organization subdomain")
        parser.add_argument("--language", action="append", help="Language to export (repeatable)")
        parser.add_argument(
            "--article", action="append", help="Public article path to export (repeatable)"
        )
        parser.add_argument(
            "--localized-integrations",
            action="store_true",
            help="Also export integration URLs with language prefixes",
        )
        parser.add_argument(
            "--auth-pages", action="store_true", help="Include anonymous login and signup forms"
        )
        parser.add_argument(
            "--localized-recovery",
            action="store_true",
            help="Also export anonymous account recovery pages with language prefixes",
        )
        parser.add_argument(
            "--localized-login-and-signup",
            action="store_true",
            help="Also export anonymous login and signup forms with language prefixes",
        )
        parser.add_argument(
            "--organization-creation",
            action="store_true",
            help="Include open organization and demo creation forms with and without language prefixes",
        )

        parser.add_argument(
            "--signup-confirmation",
            action="store_true",
            help="Include the anonymous signup confirmation form",
        )

    @override
    def handle(self, *args: object, **options: object) -> None:
        output = options["output"]
        subdomain = options["realm"]
        requested_languages = options["language"]
        requested_articles = options["article"]
        assert isinstance(output, Path)
        assert isinstance(subdomain, str)
        assert requested_languages is None or isinstance(requested_languages, list)
        assert requested_articles is None or isinstance(requested_articles, list)
        if options["localized_recovery"] and not options["auth_pages"]:
            raise CommandError("Localized recovery pages require --auth-pages")
        if options["localized_login_and_signup"] and not options["auth_pages"]:
            raise CommandError("Localized login and signup pages require --auth-pages")
        if options["organization_creation"] and not options["auth_pages"]:
            raise CommandError("Organization creation forms require --auth-pages")
        if options["signup_confirmation"]:
            if not options["auth_pages"]:
                raise CommandError("Signup confirmation forms require --auth-pages")
            if settings.DATABASE_ROUTERS or set(settings.EXTRA_INSTALLED_APPS) - {
                "analytics",
                "corporate",
                "zilencer",
            }:
                raise CommandError("Signup confirmation forms require standard Django routing")
        languages = list(dict.fromkeys(requested_languages or [settings.LANGUAGE_CODE]))
        realm = Realm.objects.filter(string_id=subdomain, deactivated=False).first()
        if realm is None:
            raise CommandError("An active organization is required")
        origin = urlsplit(realm.url)
        if (
            origin.scheme != "https"
            or origin.hostname is None
            or not validate_host(origin.hostname, settings.ALLOWED_HOSTS)
            or get_subdomain_from_hostname(origin.netloc) != realm.string_id
            or realm.string_id
            in {settings.SOCIAL_AUTH_SUBDOMAIN, settings.SELF_HOSTING_MANAGEMENT_SUBDOMAIN}
            or settings.USE_X_FORWARDED_HOST
            or settings.FORCE_SCRIPT_NAME is not None
        ):
            raise CommandError("A canonical HTTPS organization host is required")
        if not set(languages).issubset(dict(settings.LANGUAGES)):
            raise CommandError("Each requested language must be configured in Django")

        paths = ["/api/", "/policies/", "/integrations/"]
        paths += [f"/integrations/category/{slug}" for slug in sorted(CATEGORIES)]
        articles = list(dict.fromkeys(requested_articles or []))
        if any(ARTICLE_PATH.fullmatch(article) is None for article in articles):
            raise CommandError("Each article requires a public API, policy or integration path")
        paths.extend(articles)
        auth = {}
        creation_paths: list[str] = []
        root_realm = Realm.objects.filter(string_id=Realm.SUBDOMAIN_FOR_ROOT_DOMAIN)
        creation_root_realm_exists = None
        if options["auth_pages"]:
            name = settings.CSRF_COOKIE_NAME
            if (
                settings.TWO_FACTOR_AUTHENTICATION_ENABLED
                or settings.CSRF_USE_SESSIONS
                or settings.CSRF_COOKIE_DOMAIN is not None
                or not settings.CSRF_COOKIE_HTTPONLY
                or not settings.CSRF_COOKIE_SECURE
                or settings.CSRF_COOKIE_PATH != "/"
                or settings.CSRF_COOKIE_SAMESITE not in {"Lax", "Strict"}
                or not re.fullmatch(r"[A-Za-z0-9_-]{1,64}", name)
                or not 1 <= settings.CSRF_COOKIE_AGE <= 2**31 - 1
            ):
                raise CommandError(
                    "Anonymous auth pages require the supported HTTPS CSRF settings without 2FA"
                )
            with connection.cursor() as cursor:
                cursor.execute("SELECT xmin::text FROM zerver_realm WHERE id = %s", [realm.id])
                revision = cursor.fetchone()
            if revision is None:
                raise CommandError("Unable to resolve the current organization revision")
            auth = {
                "auth": {
                    "realm_revision": revision[0],
                    "cookie_name": name,
                    "cookie_age": settings.CSRF_COOKIE_AGE,
                    "same_site": settings.CSRF_COOKIE_SAMESITE,
                }
            }
            paths.extend((*AUTH_PATHS, *RECOVERY_STATUS_PATHS))
        if options["organization_creation"]:
            if not settings.OPEN_REALM_CREATION or not password_auth_enabled():
                raise CommandError(
                    "Organization creation forms require open password-based creation"
                )
            creation_paths.append("/new/")
            if settings.DEMO_ORG_DEADLINE_DAYS is not None:
                creation_paths.append("/new/demo/")
            paths.extend(creation_paths)
            creation_root_realm_exists = root_realm.exists()
        default = Client().get("/api/", secure=True, headers={"Host": origin.netloc})
        default_language = default.headers.get("Content-Language")
        if default.status_code != 200 or default.cookies or default_language is None:
            raise CommandError("Unable to resolve the default anonymous language")
        localized_paths = []
        if options["localized_integrations"]:
            localized_paths = [path for path in paths if path.startswith("/integrations/")]
        if options["localized_recovery"]:
            localized_paths.extend(RECOVERY_PATHS)
        if options["localized_login_and_signup"]:
            localized_paths.extend(ENTRY_PATHS)
        localized_paths.extend(creation_paths)
        pages = [
            render_page(origin.netloc, language, path, platform)
            for language in languages
            for path in [*paths, *(f"/{language}{page}" for page in localized_paths)]
            for platform in PLATFORMS
        ]
        if options["signup_confirmation"]:
            sample_path = SIGNUP_CONFIRMATION.format(key=SIGNUP_SAMPLE_KEY)
            # Only the form is exported. The listener checks the real database
            # confirmation before substituting a request's key.
            with patch(
                "zerver.views.registration.check_prereg_key",
                return_value=(PreregistrationUser(realm=realm), False),
            ):
                pages.extend(
                    render_page(origin.netloc, language, sample_path, platform)
                    for language in languages
                    for platform in PLATFORMS
                )
        snapshot = orjson.dumps(
            {
                "format": 1,
                "origin": realm.url,
                "realm_id": realm.id,
                "realm_uuid": str(realm.uuid),
                "subdomain": realm.string_id,
                "default_language": default_language,
                **(
                    {"creation_root_realm_exists": creation_root_realm_exists}
                    if creation_root_realm_exists is not None
                    else {}
                ),
                **auth,
                "pages": pages,
            },
            option=orjson.OPT_APPEND_NEWLINE,
        )
        if (
            creation_root_realm_exists is not None
            and root_realm.exists() != creation_root_realm_exists
        ):
            raise CommandError("The root organization changed while exporting creation forms")
        if len(snapshot) > MAX_SNAPSHOT_BYTES:
            raise CommandError("The page snapshot is too large; export fewer languages or articles")

        staged: Path | None = None
        try:
            with NamedTemporaryFile(dir=output.parent, delete=False) as temporary:
                staged = Path(temporary.name)
                temporary.write(snapshot)
            staged.replace(output)
        except OSError as exc:
            raise CommandError(f"Unable to write the public page snapshot: {exc}") from exc
        finally:
            if staged is not None:
                staged.unlink(missing_ok=True)

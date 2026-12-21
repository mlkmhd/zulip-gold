from pathlib import Path
from tempfile import NamedTemporaryFile
from urllib.parse import urlsplit

import orjson
from django.conf import settings
from django.core.management.base import CommandError, CommandParser
from django.http.request import validate_host
from django.test import Client
from typing_extensions import override

from zerver.lib.integrations import CATEGORIES
from zerver.lib.management import ZulipBaseCommand
from zerver.lib.subdomains import get_subdomain_from_hostname
from zerver.models import Realm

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


def render_page(host: str, language: str, path: str, platform: str) -> dict[str, object]:
    headers = {"Host": host, "Accept-Language": language}
    user_agent = PLATFORMS[platform]
    if user_agent is not None:
        headers["User-Agent"] = user_agent
    response = Client().get(path, secure=True, headers=headers)
    repeat = Client().get(path, secure=True, headers=headers)
    head = Client().head(path, secure=True, headers=headers)
    if (
        response.status_code != 200
        or repeat.status_code != 200
        or head.status_code != 200
        or response.cookies
        or repeat.cookies
        or head.cookies
        or response.content != repeat.content
        or response.headers != repeat.headers
        or response.headers != head.headers
        or response.headers.get("Content-Type") != "text/html; charset=utf-8"
        or response.headers.get("Content-Language") != language
        or response.headers.get("Content-Length") != str(len(response.content))
        or response.headers.get("Vary") != "Accept-Language, Cookie"
        or {name.lower() for name in response.headers} - SNAPSHOT_HEADERS - {"content-length"}
    ):
        raise CommandError(f"{path} did not return a stable anonymous page in {language} for {platform}")
    return {
        "path": path,
        "language": language,
        "platform": platform,
        "headers": {
            name.lower(): value
            for name, value in response.headers.items()
            if name.lower() in SNAPSHOT_HEADERS
        },
        "html": response.content.decode("utf-8"),
    }


class Command(ZulipBaseCommand):
    help = "Export public documentation pages for the standalone Rust listener."

    @override
    def add_arguments(self, parser: CommandParser) -> None:
        parser.add_argument("output", type=Path, help="Private destination JSON file")
        parser.add_argument("realm", help="Organization subdomain")
        parser.add_argument("--language", action="append", help="Language to export (repeatable)")

    @override
    def handle(self, *args: object, **options: object) -> None:
        output = options["output"]
        subdomain = options["realm"]
        requested_languages = options["language"]
        assert isinstance(output, Path)
        assert isinstance(subdomain, str)
        assert requested_languages is None or isinstance(requested_languages, list)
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
        default = Client().get("/api/", secure=True, headers={"Host": origin.netloc})
        default_language = default.headers.get("Content-Language")
        if default.status_code != 200 or default.cookies or default_language is None:
            raise CommandError("Unable to resolve the default anonymous language")
        snapshot = orjson.dumps(
            {
                "format": 1,
                "origin": realm.url,
                "realm_id": realm.id,
                "realm_uuid": str(realm.uuid),
                "subdomain": realm.string_id,
                "default_language": default_language,
                "pages": [
                    render_page(origin.netloc, language, path, platform)
                    for language in languages
                    for path in paths
                    for platform in PLATFORMS
                ],
            },
            option=orjson.OPT_APPEND_NEWLINE,
        )
        if len(snapshot) > MAX_SNAPSHOT_BYTES:
            raise CommandError("The page snapshot is too large; export fewer languages")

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

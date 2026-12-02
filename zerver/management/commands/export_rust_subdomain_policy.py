from pathlib import Path
from tempfile import NamedTemporaryFile

import orjson
from django.conf import settings
from django.core.management.base import CommandError, CommandParser
from typing_extensions import override

from zerver.lib.management import ZulipBaseCommand
from zerver.lib.name_restrictions import GENERIC_RESERVED_SUBDOMAINS, ZULIP_RESERVED_SUBDOMAINS


class Command(ZulipBaseCommand):
    help = "Export the effective realm subdomain reservation policy for zulip-http."

    @override
    def add_arguments(self, parser: CommandParser) -> None:
        parser.add_argument("output", type=Path, help="Destination JSON file")

    @override
    def handle(self, *args: object, **options: object) -> None:
        output = options["output"]
        assert isinstance(output, Path)
        policy = {
            "format": 1,
            "root_landing_page": settings.ROOT_DOMAIN_LANDING_PAGE,
            "social_auth_name": settings.SOCIAL_AUTH_SUBDOMAIN,
            "self_hosting_management_name": settings.SELF_HOSTING_MANAGEMENT_SUBDOMAIN,
            "corporate": settings.CORPORATE_ENABLED,
            "zulip_names": sorted(ZULIP_RESERVED_SUBDOMAINS),
            "generic_names": sorted(GENERIC_RESERVED_SUBDOMAINS),
        }

        staged: Path | None = None
        try:
            with NamedTemporaryFile(dir=output.parent, delete=False) as temporary:
                staged = Path(temporary.name)
                temporary.write(orjson.dumps(policy, option=orjson.OPT_APPEND_NEWLINE))
            staged.replace(output)
        except OSError as exc:
            raise CommandError(f"Unable to write the realm subdomain policy: {exc}") from exc
        finally:
            if staged is not None:
                staged.unlink(missing_ok=True)

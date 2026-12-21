from pathlib import Path
from tempfile import NamedTemporaryFile

import orjson
from django.core.management.base import CommandError, CommandParser
from typing_extensions import override

from zerver.lib.management import ZulipBaseCommand
from zerver.lib.rust_public_settings import export_public_settings_policy


class Command(ZulipBaseCommand):
    help = "Export immutable public server settings for the standalone Rust reader."

    @override
    def add_arguments(self, parser: CommandParser) -> None:
        parser.add_argument("output", type=Path, help="Destination JSON file")
        parser.add_argument(
            "--social-auth-start",
            action="store_true",
            help="Include the configured OAuth initiation routes.",
        )
        parser.add_argument(
            "--saml-metadata",
            action="store_true",
            help="Include the public SAML service provider metadata.",
        )

    @override
    def handle(self, *args: object, **options: object) -> None:
        output = options["output"]
        assert isinstance(output, Path)
        policy = export_public_settings_policy(
            include_social_auth_start=bool(options["social_auth_start"]),
            include_saml_metadata=bool(options["saml_metadata"]),
        )
        staged: Path | None = None
        try:
            with NamedTemporaryFile(dir=output.parent, delete=False) as temporary:
                staged = Path(temporary.name)
                temporary.write(orjson.dumps(policy, option=orjson.OPT_APPEND_NEWLINE))
            staged.replace(output)
        except OSError as exc:
            raise CommandError(f"Unable to write the public server settings: {exc}") from exc
        finally:
            if staged is not None:
                staged.unlink(missing_ok=True)

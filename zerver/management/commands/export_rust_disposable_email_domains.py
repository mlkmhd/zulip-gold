from pathlib import Path

from django.core.management.base import CommandError, CommandParser
from typing_extensions import override

from zerver.lib.management import ZulipBaseCommand
from zerver.lib.name_restrictions import DISPOSABLE_DOMAINS, OVERRIDE_ALLOW_EMAIL_DOMAINS
from zerver.management.commands.export_rust_alert_word_cache import publish_json


class Command(ZulipBaseCommand):
    help = "Export Django's disposable email domain policy for zulip-http."

    @override
    def add_arguments(self, parser: CommandParser) -> None:
        parser.add_argument("output", type=Path, help="Destination JSON file")

    @override
    def handle(self, *args: object, **options: object) -> None:
        output = options["output"]
        assert isinstance(output, Path)
        try:
            publish_json(
                output, {"domains": sorted(DISPOSABLE_DOMAINS - OVERRIDE_ALLOW_EMAIL_DOMAINS)}
            )
        except OSError as exc:
            raise CommandError(
                f"Unable to write the disposable email domain policy: {exc}"
            ) from exc

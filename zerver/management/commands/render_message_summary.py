import struct
import sys
from typing import Any

import orjson
from django.core.management.base import BaseCommand, CommandError
from django.db import close_old_connections
from typing_extensions import override

from zerver.lib.markdown import markdown_convert
from zerver.models import Realm

MAX_RENDER_REQUEST = 8 * 1024 * 1024 + 128
MAX_RENDER_RESPONSE = 64 * 1024 * 1024


class Command(BaseCommand):
    help = "Render provider output received from the Rust message summary service."

    @override
    def handle(self, *args: Any, **options: Any) -> None:
        reader = sys.stdin.buffer
        writer = sys.stdout.buffer
        while header := reader.read(4):
            if len(header) != 4:
                raise CommandError("Incomplete message summary frame")
            (size,) = struct.unpack("!I", header)
            if size > MAX_RENDER_REQUEST:
                raise CommandError("Message summary is too large")
            data = reader.read(size)
            if len(data) != size:
                raise CommandError("Incomplete message summary request")
            request = orjson.loads(data)
            close_old_connections()
            try:
                realm = Realm.objects.get(id=request["realm_id"])
                rendered = markdown_convert(
                    request["content"], message_realm=realm
                ).rendered_content
            finally:
                close_old_connections()
            response = orjson.dumps(rendered)
            if len(response) > MAX_RENDER_RESPONSE:
                raise CommandError("Rendered message summary is too large")
            writer.write(struct.pack("!I", len(response)))
            writer.write(response)
            writer.flush()

import orjson
from typing_extensions import override

from zerver.lib.management import ZulipBaseCommand
from zerver.lib.mime_types import INLINE_MIME_TYPES
from zerver.lib.thumbnail import THUMBNAIL_OUTPUT_FORMATS, TRANSCODED_IMAGE_FORMAT, ThumbnailFormat


def export_variant(variant: ThumbnailFormat) -> dict[str, str | int | bool]:
    return {
        "extension": variant.extension,
        "width": variant.max_width,
        "height": variant.max_height,
        "animated": variant.animated,
    }


class Command(ZulipBaseCommand):
    help = "Print the thumbnail readiness configuration as JSON."

    @override
    def handle(self, *args: object, **options: object) -> str:
        return orjson.dumps(
            {
                "schema_version": 1,
                "normal": [export_variant(variant) for variant in THUMBNAIL_OUTPUT_FORMATS],
                "transcode": export_variant(TRANSCODED_IMAGE_FORMAT),
                "inline_mime": sorted(set(INLINE_MIME_TYPES)),
            }
        ).decode()

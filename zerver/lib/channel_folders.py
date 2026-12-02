from dataclasses import asdict, dataclass
from typing import Any, Literal, cast

from django.db.models import QuerySet
from django.utils.translation import gettext as _

from zerver.lib.exceptions import JsonableError
from zerver.lib.markdown import markdown_convert
from zerver.lib.native_backend import load_native_contract
from zerver.lib.streams import get_web_public_streams_queryset
from zerver.lib.string_validation import check_string_is_printable
from zerver.lib.timestamp import datetime_to_timestamp
from zerver.models import ChannelFolder, Realm, Stream, UserProfile

try:
    _rust_channel_folder_display = load_native_contract(
        "ZULIP_RUST_CHANNEL_FOLDER_DISPLAY", "CHANNEL_FOLDER_DISPLAY_ORDER_API"
    )
except ImportError:
    _rust_channel_folder_display = None

_rust_plan_channel_folder_display_order = getattr(
    _rust_channel_folder_display, "plan_channel_folder_display_order", None
)


try:
    _channel_folder_display_rows_backend = load_native_contract(
        "ZULIP_RUST_CHANNEL_FOLDER_DISPLAY", "CHANNEL_FOLDER_DISPLAY_ROWS_API"
    )
except ImportError:
    _channel_folder_display_rows_backend = None

_sort_prepared_channel_folder_rows = getattr(
    _channel_folder_display_rows_backend, "sort_prepared_channel_folder_rows", None
)


@dataclass
class ChannelFolderData:
    id: int
    name: str
    description: str
    rendered_description: str
    order: int
    creator_id: int | None
    date_created: int
    is_archived: bool


_channel_folder_response_backend = load_native_contract(
    "ZULIP_RUST_CHANNEL_FOLDER_RESPONSE", "CHANNEL_FOLDER_RESPONSE_API"
)
_channel_folder_ordered_payloads_backend = load_native_contract(
    "ZULIP_RUST_CHANNEL_FOLDER_RESPONSE", "CHANNEL_FOLDER_ORDERED_PAYLOADS_API"
)
_assemble_ordered_channel_folder_payloads = getattr(
    _channel_folder_ordered_payloads_backend, "assemble_ordered_channel_folder_payloads", None
)
_build_prepared_channel_folder_data = getattr(
    _channel_folder_response_backend, "build_prepared_channel_folder_data", None
)
_build_prepared_channel_folder_models = getattr(
    _channel_folder_response_backend, "build_prepared_channel_folder_models", None
)


def format_channel_folder_payloads(folders: list[ChannelFolderData]) -> list[dict[str, Any]]:
    native = getattr(_channel_folder_response_backend, "assemble_channel_folder_payloads", None)
    if callable(native):
        payloads = cast("list[dict[str, Any]] | None", native(folders, ChannelFolderData))
        if payloads is not None:
            return payloads
    return [asdict(folder) for folder in folders]


def check_channel_folder_name(name: str, realm: Realm) -> None:
    if name.strip() == "":
        raise JsonableError(_("Channel folder name can't be empty."))

    invalid_character_pos = check_string_is_printable(name)
    if invalid_character_pos is not None:
        raise JsonableError(
            _("Invalid character in channel folder name, at position {position}.").format(
                position=invalid_character_pos
            )
        )

    if ChannelFolder.objects.filter(name__iexact=name, realm=realm, is_archived=False).exists():
        raise JsonableError(_("Channel folder name already in use"))


def render_channel_folder_description(text: str, realm: Realm, *, acting_user: UserProfile) -> str:
    return markdown_convert(
        text, message_realm=realm, no_previews=True, acting_user=acting_user
    ).rendered_content


def get_channel_folder_data(channel_folder: ChannelFolder) -> ChannelFolderData:
    if _build_prepared_channel_folder_data is not None and type(channel_folder) is ChannelFolder:
        return _build_prepared_channel_folder_data(
            channel_folder, ChannelFolderData, datetime_to_timestamp
        )
    date_created = datetime_to_timestamp(channel_folder.date_created)
    return ChannelFolderData(
        id=channel_folder.id,
        name=channel_folder.name,
        description=channel_folder.description,
        rendered_description=channel_folder.rendered_description,
        order=channel_folder.order,
        date_created=date_created,
        creator_id=channel_folder.creator_id,
        is_archived=channel_folder.is_archived,
    )


_reference_folder_data = get_channel_folder_data
_reference_folder_builder = _build_prepared_channel_folder_data


def _render_selected_folder_models(folders: QuerySet[ChannelFolder]) -> list[ChannelFolderData]:
    native = _build_prepared_channel_folder_models
    if (
        native is not None
        and type(folders) is QuerySet
        and get_channel_folder_data is _reference_folder_data
        and _build_prepared_channel_folder_data is _reference_folder_builder
    ):
        result = native(folders, ChannelFolder, ChannelFolderData, datetime_to_timestamp)
        if result is not None:
            return cast(list[ChannelFolderData], result)
    return [get_channel_folder_data(folder) for folder in folders]


def _native_channel_folder_order_for_display(
    channel_folders: list[ChannelFolderData], key: Literal["order", "id"]
) -> list[ChannelFolderData] | None:
    if _sort_prepared_channel_folder_rows is not None:
        projected = cast(
            "list[ChannelFolderData] | None",
            _sort_prepared_channel_folder_rows(channel_folders, ChannelFolderData, key),
        )
        if projected is not None:
            return projected

    if not callable(_rust_plan_channel_folder_display_order) or any(
        type(folder) is not ChannelFolderData for folder in channel_folders
    ):
        return None
    keys = [getattr(folder, key) for folder in channel_folders]
    if any(type(value) is not int for value in keys):
        return None
    positions = _rust_plan_channel_folder_display_order(keys)
    if type(positions) is not list or len(positions) != len(channel_folders):
        return None

    ordered = []
    previous: tuple[int, int] | None = None
    for position in positions:
        if type(position) is not int or not 0 <= position < len(channel_folders):
            return None
        current = (keys[position], position)
        if previous is not None and current <= previous:
            return None
        previous = current
        ordered.append(channel_folders[position])
    return ordered


def _load_realm_folder_rows(realm: Realm, include_archived: bool) -> list[ChannelFolderData]:
    folders = ChannelFolder.objects.filter(realm=realm)
    if not include_archived:
        folders = folders.exclude(is_archived=True)

    return _render_selected_folder_models(folders)


def _order_realm_folder_rows(channel_folders: list[ChannelFolderData]) -> list[ChannelFolderData]:
    projected = _native_channel_folder_order_for_display(channel_folders, "order")
    if projected is not None:
        return projected
    return sorted(channel_folders, key=lambda folder: folder.order)


def get_channel_folders_in_realm(
    realm: Realm, include_archived: bool = False
) -> list[ChannelFolderData]:
    return _order_realm_folder_rows(_load_realm_folder_rows(realm, include_archived))


def get_channel_folder_payloads_in_realm(
    realm: Realm, include_archived: bool
) -> list[dict[str, Any]]:
    folders = _load_realm_folder_rows(realm, include_archived)
    native = _assemble_ordered_channel_folder_payloads
    if native is not None:
        payloads = cast("list[dict[str, Any]] | None", native(folders, ChannelFolderData))
        if payloads is not None:
            return payloads
    return format_channel_folder_payloads(_order_realm_folder_rows(folders))


def get_channel_folder_by_id(channel_folder_id: int, realm: Realm) -> ChannelFolder:
    try:
        channel_folder = ChannelFolder.objects.get(id=channel_folder_id, realm=realm)
        return channel_folder
    except ChannelFolder.DoesNotExist:
        raise JsonableError(_("Invalid channel folder ID"))


def get_channel_folders_for_spectators(realm: Realm) -> list[ChannelFolderData]:
    folder_ids_for_web_public_streams = set(
        get_web_public_streams_queryset(realm).values_list("folder_id", flat=True)
    )
    folders = ChannelFolder.objects.filter(id__in=folder_ids_for_web_public_streams)
    channel_folders = _render_selected_folder_models(folders)
    projected = _native_channel_folder_order_for_display(channel_folders, "id")
    if projected is not None:
        return projected
    return sorted(channel_folders, key=lambda folder: folder.id)


def check_channel_folder_in_use(channel_folder: ChannelFolder) -> bool:
    if Stream.objects.filter(folder=channel_folder).exists():
        return True
    return False

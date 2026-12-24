from collections.abc import Callable
from os import environ
from typing import NamedTuple

from django.db import connections, router
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_init, pre_init

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import DefaultStreamGroup, Realm, Stream
from zerver.models.streams import get_default_stream_groups


class SignupStreamGroup(NamedTuple):
    id: int
    name: str
    description: str
    stream_names: list[str]


_flag = "ZULIP_RUST_SIGNUP_STREAM_GROUP_READ"
_contract = "SIGNUP_STREAM_GROUP_READ_API"
_backend = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_read_native: Callable[[CursorWrapper, list[int]], dict[int, list[str]]] | None = (
    getattr(_backend, "read_signup_stream_group_names", None)
    if getattr(_backend, _contract, None) == 1
    else None
)


def get_signup_stream_groups(realm: Realm) -> list[SignupStreamGroup]:
    groups = list(get_default_stream_groups(realm))
    if (
        _read_native is not None
        and groups
        and is_exact_runtime_type(realm, Realm)
        and not router.routers
        and not any(
            signal.has_listeners(model)
            for model in (DefaultStreamGroup, Stream)
            for signal in (pre_init, post_init)
        )
    ):
        database = router.db_for_read(Stream)
        connection = connections[database]
        if connection.vendor == "postgresql" and all(
            group._state.db == database for group in groups
        ):
            with connection.cursor() as cursor:
                names = _read_native(cursor, [group.id for group in groups])
            return [
                SignupStreamGroup(group.id, group.name, group.description, names.get(group.id, []))
                for group in groups
            ]

    return [
        SignupStreamGroup(
            group.id,
            group.name,
            group.description,
            [stream.name for stream in group.streams.order_by("name", "id")],
        )
        for group in groups
    ]

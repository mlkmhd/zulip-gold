"""Native catalog shaping without changing the Django registry or templates."""

from collections.abc import Callable, Iterable
from typing import cast

from zerver.lib.native_backend import load_native_contract

_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_REGISTRATION_BOT_CATALOG", "PREPARED_REGISTRATION_BOT_CATALOG_API"
)


def embedded(
    bots: Iterable[object], load_template: Callable[[str], object]
) -> list[dict[str, object]] | None:
    native = getattr(_backend, "build_prepared_embedded_bot_catalog", None)
    if not callable(native):
        return None
    return cast(list[dict[str, object]], native(bots, load_template))


def incoming(
    integrations: Iterable[object], event_types: Callable[..., object]
) -> list[dict[str, object]] | None:
    native = getattr(_backend, "build_prepared_webhook_bot_catalog", None)
    if not callable(native):
        return None
    return cast(list[dict[str, object]], native(integrations, event_types))

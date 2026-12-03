from typing import Literal, TypeAlias

from zerver.lib.native_backend import load_native_contract

_path_backend = load_native_contract("ZULIP_RUST_REALM_ASSET_PATH", "REALM_ASSET_PATH_API")
_render_realm_asset_path = getattr(_path_backend, "render_realm_asset_path", None)


RealmAsset: TypeAlias = Literal["icon", "logo", "night_logo"]


def realm_asset_path(realm_id: int, asset: RealmAsset) -> str:
    if callable(_render_realm_asset_path) and type(realm_id) is int:
        path = _render_realm_asset_path(realm_id, asset)
        if isinstance(path, str):
            return path
    return f"{realm_id}/realm/{asset}.png"

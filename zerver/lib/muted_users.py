from datetime import datetime
from typing import Any, cast

from zerver.lib.cache import cache_with_key, get_muting_users_cache_key
from zerver.lib.event_types import MutedUser as MutedUserData
from zerver.lib.native_backend import load_native_contract
from zerver.lib.timestamp import datetime_to_timestamp
from zerver.lib.utils import assert_is_not_none
from zerver.models import MutedUser, UserProfile

_native_muted_user_presentation = load_native_contract(
    "ZULIP_RUST_PREPARED_MUTED_USER_PRESENTATION", "PREPARED_MUTED_USER_PRESENTATION_API"
)
_render_prepared_muted_users = getattr(
    _native_muted_user_presentation, "render_prepared_muted_users", None
)
_render_prepared_muted_user_bootstrap = getattr(
    _native_muted_user_presentation, "render_prepared_muted_user_bootstrap", None
)


_render_projected_muted_user_bootstrap = getattr(
    _native_muted_user_presentation, "render_projected_muted_user_bootstrap", None
)


def get_muted_user_bootstrap(user_profile: UserProfile) -> list[dict[str, Any]]:
    native = _render_projected_muted_user_bootstrap
    if native is not None:
        rows = MutedUser.objects.filter(user_profile=user_profile).values_list(
            "muted_user_id", "date_muted"
        )
        result = cast("list[dict[str, Any]] | None", native(rows, datetime_to_timestamp))
        if result is not None:
            return result
    return render_muted_user_bootstrap(get_user_mutes(user_profile))


def get_user_mutes(user_profile: UserProfile) -> list[MutedUserData]:
    rows = MutedUser.objects.filter(user_profile=user_profile).values(
        "muted_user_id",
        "date_muted",
    )
    if _render_prepared_muted_users is not None:
        return _render_prepared_muted_users(
            rows, MutedUserData, assert_is_not_none, datetime_to_timestamp
        )
    return [
        MutedUserData(
            id=row["muted_user_id"],
            timestamp=datetime_to_timestamp(assert_is_not_none(row["date_muted"])),
        )
        for row in rows
    ]


def render_muted_user_bootstrap(rows: list[MutedUserData]) -> list[dict[str, Any]]:
    if _render_prepared_muted_user_bootstrap is not None:
        return _render_prepared_muted_user_bootstrap(rows)
    return [muted_user.model_dump() for muted_user in rows]


def add_user_mute(user_profile: UserProfile, muted_user: UserProfile, date_muted: datetime) -> None:
    MutedUser.objects.create(
        user_profile=user_profile,
        muted_user=muted_user,
        date_muted=date_muted,
    )


def get_mute_object(user_profile: UserProfile, muted_user: UserProfile) -> MutedUser | None:
    try:
        return MutedUser.objects.get(user_profile=user_profile, muted_user=muted_user)
    except MutedUser.DoesNotExist:
        return None


@cache_with_key(get_muting_users_cache_key, timeout=3600 * 24 * 7)
def get_muting_users(muted_user_id: int) -> set[int]:
    """
    This is kind of the inverse of `get_user_mutes` above.
    While `get_user_mutes` is mainly used for event system work,
    this is used in the message send codepath, to get a list
    of IDs of users who have muted a particular user.
    The result will also include deactivated users.
    """
    rows = MutedUser.objects.filter(
        muted_user_id=muted_user_id,
    ).values("user_profile_id")
    return {row["user_profile_id"] for row in rows}

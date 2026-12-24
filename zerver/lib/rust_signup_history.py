from collections.abc import Callable
from os import environ

from django.db import connections, router, transaction
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_init, pre_init

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import OnboardingUserMessage, UserMessage, UserProfile

_flag = "ZULIP_RUST_SIGNUP_HISTORY_WRITE"
_contract = "SIGNUP_HISTORY_WRITE_API"
_backend = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_write_native: (
    Callable[[CursorWrapper, int, int, list[int], tuple[int, int], tuple[int, int, int, int]], bool]
    | None
) = (
    getattr(_backend, "write_signup_history", None)
    if getattr(_backend, _contract, None) == 1
    else None
)


def try_add_signup_history(
    user: UserProfile,
    recipient_ids: list[int],
    *,
    realm_creation: bool,
    recent_limit: int,
    unread_limit: int,
) -> bool:
    if (
        _write_native is None
        or not is_exact_runtime_type(user, UserProfile)
        or user._state.adding
        or router.routers
        or recent_limit < 0
        or unread_limit < 0
        or any(
            signal.has_listeners(model)
            for signal in (pre_init, post_init)
            for model in (OnboardingUserMessage, UserMessage)
        )
    ):
        return False
    database = router.db_for_write(UserMessage)
    connection = connections[database]
    if (
        user._state.db != database
        or connection.vendor != "postgresql"
        or not connection.in_atomic_block
    ):
        return False

    with transaction.atomic(using=database, savepoint=False), connection.cursor() as cursor:
        return _write_native(
            cursor,
            user.realm_id,
            user.id,
            recipient_ids,
            (recent_limit, unread_limit),
            (
                0 if realm_creation else UserMessage.flags.historical.mask,
                UserMessage.flags.read.mask,
                UserMessage.flags.starred.mask,
                OnboardingUserMessage.flags.starred.mask,
            ),
        )

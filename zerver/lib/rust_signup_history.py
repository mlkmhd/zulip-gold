from collections.abc import Callable
from contextlib import suppress
from datetime import datetime
from os import environ

from django.db import IntegrityError, connections, router, transaction
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_init, post_save, pre_init, pre_save
from django.utils.timezone import now as timezone_now

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import OnboardingStep, OnboardingUserMessage, UserMessage, UserProfile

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
_welcome_flag = "ZULIP_RUST_SIGNUP_WELCOME_WRITE"
_welcome_contract = "SIGNUP_WELCOME_WRITE_API"
_welcome_backend = (
    load_native_contract(_welcome_flag, _welcome_contract)
    if environ.get(_welcome_flag) == "1"
    else None
)
_star_welcome: Callable[[CursorWrapper, int, list[int], int], None] | None = (
    getattr(_welcome_backend, "star_signup_welcome_messages", None)
    if getattr(_welcome_backend, _welcome_contract, None) == 1
    else None
)
_record_welcome: Callable[[CursorWrapper, int, datetime], None] | None = (
    getattr(_welcome_backend, "record_signup_visibility_banner", None)
    if getattr(_welcome_backend, _welcome_contract, None) == 1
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


def try_record_signup_welcome(user: UserProfile, message_ids: list[int]) -> bool:
    if (
        _star_welcome is None
        or _record_welcome is None
        or not is_exact_runtime_type(user, UserProfile)
        or user._state.adding
        or router.routers
        or any(
            signal.has_listeners(OnboardingStep)
            for signal in (pre_init, post_init, pre_save, post_save)
        )
    ):
        return False
    database = router.db_for_write(UserMessage)
    connection = connections[database]
    if (
        user._state.db != database
        or database != router.db_for_write(OnboardingStep)
        or connection.vendor != "postgresql"
        or not connection.in_atomic_block
    ):
        return False

    with connection.cursor() as cursor:
        with transaction.atomic(using=database, savepoint=False):
            _star_welcome(cursor, user.id, message_ids, UserMessage.flags.starred.mask)
        with suppress(IntegrityError), transaction.atomic(using=database):
            _record_welcome(cursor, user.id, timezone_now())
    return True

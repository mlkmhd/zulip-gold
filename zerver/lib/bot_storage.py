import os
from importlib import import_module

from django.conf import settings
from django.db import connection, transaction
from django.db.models import F, Sum
from django.db.models.functions import Length

from zerver.lib.native_backend import load_native_contract
from zerver.models import BotStorageData, UserProfile

_rust_bot_storage = (
    import_module("_zulip_backend") if os.environ.get("ZULIP_RUST_BOT_STORAGE") == "1" else None
)


_prepared_quota_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_BOT_STORAGE_DELTA", "PREPARED_BOT_STORAGE_DELTA_API"
)


class StateError(Exception):
    pass


def get_bot_storage(bot_profile: UserProfile, key: str) -> str:
    try:
        return BotStorageData.objects.get(bot_profile=bot_profile, key=key).value
    except BotStorageData.DoesNotExist:
        raise StateError("Key does not exist.")


def get_bot_storage_size(bot_profile: UserProfile, key: str | None = None) -> int:
    if key is None:
        return (
            BotStorageData.objects.filter(bot_profile=bot_profile)
            .annotate(key_size=Length("key"), value_size=Length("value"))
            .aggregate(sum=Sum(F("key_size") + F("value_size")))["sum"]
            or 0
        )
    else:
        try:
            return len(key) + len(
                BotStorageData.objects.get(bot_profile=bot_profile, key=key).value
            )
        except BotStorageData.DoesNotExist:
            return 0


def lock_bot_storage(bot_profile: UserProfile) -> None:
    # The Rust listener uses the same transaction lock, even for empty storage.
    with connection.cursor() as cursor:
        cursor.execute(
            "SELECT pg_advisory_xact_lock(hashtext('zulip.bot_storage'), %s)", [bot_profile.id]
        )


def _is_stock_storage_entry(entry: object) -> bool:
    return type(entry) is tuple and len(entry) == 2 and all(type(item) is str for item in entry)


# Embedded bots can catch StateError inside an outer transaction.
@transaction.atomic(savepoint=True)  # Roll back only this storage operation.
def set_bot_storage(bot_profile: UserProfile, entries: list[tuple[str, str]]) -> None:
    lock_bot_storage(bot_profile)
    storage_size_limit = settings.USER_STATE_SIZE_LIMIT
    measured_entries: list[tuple[str, str, int]] = []
    storage_size_difference = 0
    measure = getattr(_prepared_quota_backend, "prepared_bot_storage_delta", None)
    prepared = (
        _rust_bot_storage is None
        and measure is not None
        and type(entries) is list
        and all(_is_stock_storage_entry(entry) for entry in entries)
    )
    for key, value in entries:
        assert isinstance(key, str), "Key type should be str."
        assert isinstance(value, str), "Value type should be str."
        previous_size = get_bot_storage_size(bot_profile, key)
        if _rust_bot_storage is None and not prepared:
            storage_size_difference += len(key) + len(value) - previous_size
        else:
            measured_entries.append((key, value, previous_size))
    if _rust_bot_storage is not None:
        storage_size_difference = _rust_bot_storage.storage_size_difference(measured_entries)
    elif prepared and measure is not None:
        delta = measure(measured_entries)
        if delta is None:
            delta = sum(
                len(key) + len(value) - previous for key, value, previous in measured_entries
            )
        storage_size_difference = delta
    new_storage_size = get_bot_storage_size(bot_profile) + storage_size_difference
    if new_storage_size > storage_size_limit:
        raise StateError(
            f"Request exceeds storage limit by {new_storage_size - storage_size_limit} characters. The limit is {storage_size_limit} characters."
        )
    else:
        for key, value in entries:
            BotStorageData.objects.update_or_create(
                bot_profile=bot_profile, key=key, defaults={"value": value}
            )


@transaction.atomic(savepoint=True)  # Roll back only this storage operation.
def remove_bot_storage(bot_profile: UserProfile, keys: list[str] | None) -> None:
    lock_bot_storage(bot_profile)
    queryset = BotStorageData.objects.filter(bot_profile=bot_profile)
    if keys is not None:
        queryset = queryset.filter(key__in=keys)
        if queryset.count() < len(keys):
            raise StateError("Key does not exist.")
    queryset.delete()


def is_key_in_bot_storage(bot_profile: UserProfile, key: str) -> bool:
    return BotStorageData.objects.filter(bot_profile=bot_profile, key=key).exists()


def get_keys_in_bot_storage(bot_profile: UserProfile) -> list[str]:
    return list(
        BotStorageData.objects.filter(bot_profile=bot_profile).values_list("key", flat=True)
    )

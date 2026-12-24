import os
import re
import secrets
from collections.abc import Callable, Mapping
from typing import Any

import orjson
import redis
from django.conf import settings

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract

# Redis accepts keys up to 512MB in size, but there's no reason for us to use such size,
# so we want to stay limited to 1024 characters.
MAX_KEY_LENGTH = 1024

_external_login_write_flag = "ZULIP_RUST_EXTERNAL_LOGIN_STATE_WRITE"
_external_login_write_contract = "EXTERNAL_LOGIN_STATE_WRITE_API"
_external_login_write_module = (
    load_native_contract(_external_login_write_flag, _external_login_write_contract)
    if os.environ.get(_external_login_write_flag) == "1"
    else None
)
_store_external_login_state: (
    Callable[["redis.StrictRedis[bytes]", str, bytes, int], None] | None
) = (
    getattr(_external_login_write_module, "store_external_login_state", None)
    if getattr(_external_login_write_module, _external_login_write_contract, None) == 1
    else None
)


class ZulipRedisError(Exception):
    pass


class ZulipRedisKeyTooLongError(ZulipRedisError):
    pass


class ZulipRedisKeyOfWrongFormatError(ZulipRedisError):
    pass


def get_redis_client() -> "redis.StrictRedis[bytes]":
    return redis.StrictRedis(
        host=settings.REDIS_HOST,
        port=settings.REDIS_PORT,
        password=settings.REDIS_PASSWORD,
        db=0,
        decode_responses=False,
    )


def put_dict_in_redis(
    redis_client: "redis.StrictRedis[bytes]",
    key_format: str,
    data_to_store: Mapping[str, Any],
    expiration_seconds: int,
    token_length: int = 64,
    token: str | None = None,
) -> str:
    key_length = len(key_format) - len("{token}") + token_length
    if key_length > MAX_KEY_LENGTH:
        raise ZulipRedisKeyTooLongError(
            f"Requested key too long in put_dict_in_redis. Key format: {key_format}, token length: {token_length}",
        )
    generated_token = token is None
    if token is None:
        token = secrets.token_hex(token_length // 2)
    key = key_format.format(token=token)
    if (
        _store_external_login_state is not None
        and generated_token
        and key_format == "login_key_{token}"
        and token_length == 32
        and is_exact_runtime_type(expiration_seconds, int)
        and expiration_seconds > 0
    ):
        _store_external_login_state(
            redis_client, token, orjson.dumps(data_to_store), expiration_seconds
        )
        return key

    with redis_client.pipeline() as pipeline:
        pipeline.set(key, orjson.dumps(data_to_store))
        pipeline.expire(key, expiration_seconds)
        pipeline.execute()

    return key


def get_dict_from_redis(
    redis_client: "redis.StrictRedis[bytes]",
    key_format: str,
    key: str,
) -> dict[str, Any] | None:
    # This function requires inputting the intended key_format to validate
    # that the key fits it, as an additionally security measure. This protects
    # against bugs where a caller requests a key based on user input and doesn't
    # validate it - which could potentially allow users to poke around arbitrary Redis keys.
    if len(key) > MAX_KEY_LENGTH:
        raise ZulipRedisKeyTooLongError(
            f"Requested key too long in get_dict_from_redis: {key}",
        )
    validate_key_fits_format(key, key_format)

    data = redis_client.get(key)
    if data is None:
        return None
    return orjson.loads(data)


def validate_key_fits_format(key: str, key_format: str) -> None:
    assert "{token}" in key_format
    regex = key_format.format(token=r"[a-zA-Z0-9]+")

    if not re.fullmatch(regex, key):
        raise ZulipRedisKeyOfWrongFormatError(f"{key} does not match format {key_format}")


REDIS_KEY_PREFIX = ""


def bounce_redis_key_prefix_for_testing(test_name: str) -> None:
    global REDIS_KEY_PREFIX
    REDIS_KEY_PREFIX = test_name + ":" + str(os.getpid()) + ":"

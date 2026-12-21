from collections.abc import Callable, Sequence
from datetime import datetime, timezone
from os import environ

from jwt.algorithms import HMACAlgorithm
from jwt.exceptions import InvalidKeyError

from zerver.lib.native_backend import load_native_contract

_flag = "ZULIP_RUST_JWT_VERIFICATION"
_contract = "JWT_EMAIL_VERIFICATION_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_verify_native: Callable[[str, bytes, float], str | None] | None = (
    getattr(_module, "verify_django_hs256_email", None)
    if getattr(_module, _contract, None) == 1
    else None
)
_hs256 = HMACAlgorithm(HMACAlgorithm.SHA256)


def try_verify_jwt_email(token: str, key: bytes | str, algorithms: Sequence[str]) -> str | None:
    if _verify_native is None or algorithms not in (["HS256"], ("HS256",)):
        return None
    try:
        prepared_key = _hs256.prepare_key(key)
    except (InvalidKeyError, TypeError):
        return None
    if len(prepared_key) < 32:
        return None
    return _verify_native(token, prepared_key, datetime.now(tz=timezone.utc).timestamp())

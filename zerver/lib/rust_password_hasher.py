from collections.abc import Callable
from os import environ

from django.contrib.auth.hashers import Argon2PasswordHasher
from typing_extensions import override

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract

_verify_flag = "ZULIP_RUST_PASSWORD_VERIFICATION"
_encode_flag = "ZULIP_RUST_PASSWORD_ENCODING"
_verify_contract = "ARGON2_VERIFICATION_API"
_encode_contract = "ARGON2_ENCODING_API"
_module = None
if environ.get(_encode_flag) == "1":
    _module = load_native_contract(_encode_flag, _encode_contract)
elif environ.get(_verify_flag) == "1":
    _module = load_native_contract(_verify_flag, _verify_contract)
_verify_native: Callable[[str, str], bool | None] | None = (
    getattr(_module, "verify_django_argon2", None)
    if environ.get(_verify_flag) == "1" and getattr(_module, _verify_contract, None) == 1
    else None
)
_encode_native: Callable[[str, str], str | None] | None = (
    getattr(_module, "encode_django_argon2", None)
    if environ.get(_encode_flag) == "1" and getattr(_module, _encode_contract, None) == 1
    else None
)


class RustArgon2PasswordHasher(Argon2PasswordHasher):
    @override
    def encode(self, password: str, salt: str) -> str:
        if (
            _encode_native is not None
            and self.algorithm == "argon2"
            and is_exact_runtime_type(password, str)
            and is_exact_runtime_type(salt, str)
        ):
            params = self.params()
            if params.type.name == "ID" and (
                params.version,
                params.memory_cost,
                params.time_cost,
                params.parallelism,
                params.hash_len,
            ) == (19, 102400, 2, 8, 32):
                encoded = _encode_native(password, salt)
                if encoded is not None:
                    return encoded
        return super().encode(password, salt)

    @override
    def verify(self, password: str, encoded: str) -> bool:
        if (
            _verify_native is not None
            and is_exact_runtime_type(password, str)
            and is_exact_runtime_type(encoded, str)
        ):
            verified = _verify_native(password, encoded)
            if verified is not None:
                return verified
        return super().verify(password, encoded)

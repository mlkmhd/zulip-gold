from collections.abc import Callable
from os import environ

from django.contrib.auth.hashers import Argon2PasswordHasher
from typing_extensions import override

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract

_flag = "ZULIP_RUST_PASSWORD_VERIFICATION"
_contract = "ARGON2_VERIFICATION_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_verify_native: Callable[[str, str], bool | None] | None = (
    getattr(_module, "verify_django_argon2", None)
    if getattr(_module, _contract, None) == 1
    else None
)


class RustArgon2PasswordHasher(Argon2PasswordHasher):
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

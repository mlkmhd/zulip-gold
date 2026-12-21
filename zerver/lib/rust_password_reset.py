from collections.abc import Callable
from os import environ

from django.contrib.auth.tokens import PasswordResetTokenGenerator
from django.utils.http import int_to_base36
from typing_extensions import override

from zerver.lib.native_backend import load_native_contract
from zerver.models import UserProfile

_flag = "ZULIP_RUST_PASSWORD_RESET_TOKEN"
_contract = "PASSWORD_RESET_TOKEN_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_sign: Callable[[bytes, str, str, bytes], str] | None = (
    getattr(_module, "sign_password_reset_payload", None)
    if getattr(_module, _contract, None) == 1
    else None
)


class RustPasswordResetTokenGenerator(PasswordResetTokenGenerator):
    @override
    def _make_token_with_timestamp(
        self, user: UserProfile, timestamp: int, secret: str | bytes
    ) -> str:
        if _sign is None or self.algorithm != "sha256" or not isinstance(secret, str):
            return super()._make_token_with_timestamp(user, timestamp, secret)
        return _sign(
            self.key_salt.encode(),
            secret,
            int_to_base36(timestamp),
            self._make_hash_value(user, timestamp).encode(),
        )


password_reset_token_generator = RustPasswordResetTokenGenerator() if _sign is not None else None

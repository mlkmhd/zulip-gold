from collections.abc import Callable
from os import environ

from social_core.backends.oauth import BaseOAuth2
from social_core.exceptions import AuthMissingParameter, AuthStateForbidden, AuthStateMissing
from social_django.strategy import DjangoStrategy

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract

_flag = "ZULIP_RUST_OAUTH_SESSION_STATE"
_contract = "OAUTH_SESSION_STATE_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_generate: Callable[[], str] | None = (
    getattr(_module, "generate_oauth_state", None)
    if getattr(_module, _contract, None) == 1
    else None
)
_compare: Callable[[bytes, bytes], bool] | None = (
    getattr(_module, "oauth_states_match", None) if getattr(_module, _contract, None) == 1 else None
)


def try_generate_state(backend: BaseOAuth2) -> str | None:
    if (
        _generate is None
        or not is_exact_runtime_type(backend.strategy, DjangoStrategy)
        or getattr(backend.strategy.random_string, "__func__", None)
        is not DjangoStrategy.random_string
    ):
        return None
    return _generate()


def try_validate_state(backend: BaseOAuth2) -> str | None:
    if (
        _compare is None
        or not is_exact_runtime_type(backend.strategy, DjangoStrategy)
        or not (backend.STATE_PARAMETER or backend.REDIRECT_STATE)
    ):
        return None

    state = backend.get_session_state()
    request_state = backend.get_request_state()
    if not request_state:
        raise AuthMissingParameter(backend, "state")
    if not state:
        raise AuthStateMissing(backend, "state")
    if type(request_state) is not str or type(state) is not str:
        return None
    if not _compare(request_state.encode("utf-8"), state.encode("utf-8")):
        raise AuthStateForbidden(backend)
    return state

from collections.abc import Callable
from os import environ
from urllib.parse import unquote, urlsplit, urlunsplit

from social_core.backends.oauth import BaseOAuth2
from social_core.utils import url_add_parameters

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract

_flag = "ZULIP_RUST_OAUTH_AUTHORIZATION_QUERY"
_contract = "OAUTH_AUTHORIZATION_QUERY_API"
_module = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_encode: Callable[[list[tuple[str, str]]], str] | None = (
    getattr(_module, "encode_oauth_authorization_query", None)
    if getattr(_module, _contract, None) == 1
    else None
)


def try_authorization_url(backend: BaseOAuth2) -> str | None:
    if _encode is None:
        return None

    # Keep the provider's state, scope and extra argument handling from BaseOAuth2.auth_url.
    state = backend.get_or_create_state()
    params = backend.auth_params(state)
    params.update(backend.get_scope_argument())
    params.update(backend.auth_extra_arguments())
    url = backend.authorization_url()
    unquote_query = not backend.REDIRECT_STATE
    if not params or not all(
        is_exact_runtime_type(name, str) and is_exact_runtime_type(value, str)
        for name, value in params.items()
    ):
        return url_add_parameters(url, params, unquote_query)

    parts = urlsplit(url)
    if (
        parts.scheme != "https"
        or not parts.netloc
        or parts.query
        or parts.fragment
        or urlunsplit(parts) != url
    ):
        return url_add_parameters(url, params, unquote_query)

    query = _encode(list(params.items()))
    if unquote_query:
        query = unquote(query)
    return f"{url}?{query}"

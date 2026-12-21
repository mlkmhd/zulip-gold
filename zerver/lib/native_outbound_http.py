import os
from collections.abc import Mapping
from http.client import HTTPMessage
from http.client import HTTPResponse as HTTPClientResponse
from io import BytesIO
from typing import cast
from urllib.parse import urlsplit

from requests import PreparedRequest
from requests.adapters import DEFAULT_CA_BUNDLE_PATH
from requests.exceptions import ConnectionError as RequestConnectionError
from requests.exceptions import InvalidHeader, ReadTimeout
from requests.utils import select_proxy
from urllib3 import HTTPHeaderDict, HTTPResponse

from zerver.lib.native_backend import load_native_contract

_webhook_backend = (
    load_native_contract("ZULIP_RUST_OUTGOING_WEBHOOK", "OUTGOING_WEBHOOK_TRANSPORT_API")
    if os.environ.get("ZULIP_RUST_OUTGOING_WEBHOOK") == "1"
    else None
)
_post_webhook = getattr(_webhook_backend, "post_webhook_request", None)
_push_bouncer_backend = (
    load_native_contract("ZULIP_RUST_PUSH_BOUNCER", "PUSH_BOUNCER_TRANSPORT_API")
    if os.environ.get("ZULIP_RUST_PUSH_BOUNCER") == "1"
    else None
)
_post_push_bouncer = getattr(_push_bouncer_backend, "post_push_bouncer_request", None)
_PUSH_BOUNCER_CONTENT_TYPES = {
    "/api/v1/remotes/push/notify": "application/json",
    "/api/v1/remotes/push/e2ee/notify": "application/json",
    "/api/v1/remotes/server/billing": "application/x-www-form-urlencoded",
}


class _ResponseHeaders:
    # Requests extracts cookies from the original response's raw headers,
    # including duplicate Set-Cookie lines. Rust has already closed the socket.
    def __init__(self, headers: list[tuple[str, str]]) -> None:
        self.msg = HTTPMessage()
        for name, value in headers:
            self.msg.add_header(name, value)

    def isclosed(self) -> bool:
        return True

    def close(self) -> None:
        pass


def send_proxied_request(
    role: str,
    smokescreen_proxy: str,
    request: PreparedRequest,
    *,
    stream: bool = False,
    timeout: object = None,
    verify: object = True,
    cert: object = None,
    proxies: Mapping[str, str] | None = None,
) -> HTTPResponse | None:
    if role == "webhook":
        post = _post_webhook
        operation = "Outgoing webhook"
    elif role == "push_bouncer":
        post = _post_push_bouncer
        operation = "Push bouncer"
    else:
        return None

    url = request.url
    if (
        post is None
        or request.method != "POST"
        or url is None
        or not url.startswith(("http://", "https://"))
        or select_proxy(url, proxies) != smokescreen_proxy
        or stream
        or verify is not True
        or cert is not None
        or type(timeout) is not int
        or not 1 <= timeout <= 2**31 - 1
        or "Transfer-Encoding" in request.headers
    ):
        return None

    try:
        proxy = urlsplit(smokescreen_proxy)
        target = urlsplit(url)
        if (
            proxy.scheme != "http"
            or proxy.hostname is None
            or proxy.username is not None
            or target.username is not None
        ):
            return None
        if role == "push_bouncer":
            content_type = _PUSH_BOUNCER_CONTENT_TYPES.get(target.path)
            if (
                target.scheme != "https"
                or content_type is None
                or request.headers.get("Content-Type") != content_type
            ):
                return None
        body = request.body.encode("ascii") if isinstance(request.body, str) else request.body
        prepared_headers = cast("Mapping[str, str | bytes]", request.headers)
        headers = [
            (key, value.decode("ascii") if isinstance(value, bytes) else value)
            for key, value in prepared_headers.items()
        ]
    except ValueError:
        return None
    if not isinstance(body, bytes) or not all(
        name.isascii() and value.isascii() for name, value in headers
    ):
        return None

    try:
        status, reason, response_headers, content = post(
            url, smokescreen_proxy, body, headers, DEFAULT_CA_BUNDLE_PATH, timeout
        )
    except TimeoutError as error:
        raise ReadTimeout(f"{operation} request timed out", request=request) from error
    except ConnectionError as error:
        raise RequestConnectionError(f"{operation} HTTP request failed", request=request) from error
    except ValueError as error:
        raise InvalidHeader(str(error), request=request) from error

    received = [
        (name.decode("latin-1"), value.decode("latin-1")) for name, value in response_headers
    ]
    original = _ResponseHeaders(received)
    raw = HTTPResponse(
        body=BytesIO(content),
        headers=HTTPHeaderDict(received),
        status=status,
        reason=reason.decode("latin-1"),
        original_response=cast(HTTPClientResponse, original),
        preload_content=False,
        request_method=request.method,
        request_url=url,
    )
    # libcurl removed the transfer framing. urllib3 still decodes any
    # Content-Encoding and Requests exposes the original HTTP headers.
    raw.chunked = False
    return raw

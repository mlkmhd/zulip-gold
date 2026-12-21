import os
from urllib.request import getproxies

import certifi
import httpx2
from django.conf import settings
from openai import DefaultHttpxClient, OpenAI
from typing_extensions import override

from zerver.lib.native_backend import load_native_contract

_summary_provider_backend = (
    load_native_contract("ZULIP_RUST_SUMMARY_PROVIDER", "SUMMARY_PROVIDER_API")
    if os.environ.get("ZULIP_RUST_SUMMARY_PROVIDER") == "1"
    else None
)
_post_summary_request = getattr(_summary_provider_backend, "post_summary_request", None)
native_summary_messages = getattr(_summary_provider_backend, "build_summary_request_messages", None)
native_summary_credits = getattr(_summary_provider_backend, "calculate_summary_credits", None)


class SummaryProviderTransport(httpx2.HTTPTransport):
    @override
    def handle_request(self, request: httpx2.Request) -> httpx2.Response:
        post = _post_summary_request
        url = request.url
        timeout = request.extensions.get("timeout", {})
        if (
            post is None
            or request.method != "POST"
            or not url.path.endswith("/chat/completions")
            or (
                url.scheme != "https"
                and (url.scheme != "http" or url.host not in ("127.0.0.1", "::1", "localhost"))
            )
            or any(value is not None and value <= 0 for value in timeout.values())
        ):
            return super().handle_request(request)

        try:
            headers = [
                (name.decode("ascii"), value.decode("ascii")) for name, value in request.headers.raw
            ]
        except UnicodeDecodeError:
            return super().handle_request(request)

        try:
            status, received_headers, body = post(
                str(url),
                request.content,
                headers,
                certifi.where(),
                timeout.get("connect"),
                timeout.get("read"),
            )
        except TimeoutError as error:
            raise httpx2.ReadTimeout(
                "Summary provider request timed out", request=request
            ) from error
        except ConnectionError as error:
            raise httpx2.NetworkError(
                "Summary provider HTTP request failed", request=request
            ) from error
        return httpx2.Response(status, headers=received_headers, content=body, request=request)


def summary_provider_client() -> OpenAI:
    http_client = None
    if (
        _post_summary_request is not None
        and not settings.TOPIC_SUMMARIZATION_PARAMETERS.get("stream")
        # Leave proxy, mounts and custom certificate environments to HTTPX.
        and {"http", "https", "all"}.isdisjoint(getproxies())
        and not any(os.environ.get(key) for key in ("SSL_CERT_FILE", "SSL_CERT_DIR"))
    ):
        http_client = DefaultHttpxClient(transport=SummaryProviderTransport())
    return OpenAI(
        api_key=settings.TOPIC_SUMMARIZATION_API_KEY,
        base_url=settings.TOPIC_SUMMARIZATION_API_BASE,
        http_client=http_client,
    )

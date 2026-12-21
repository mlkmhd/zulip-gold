import logging
import os
import re
from base64 import b64encode
from dataclasses import dataclass
from secrets import compare_digest
from typing import TYPE_CHECKING

import orjson
import tornado.web
from django.http import HttpResponse
from tornado.httpclient import AsyncHTTPClient, HTTPError, HTTPRequest
from tornado.httputil import HTTPServerRequest
from typing_extensions import override

if TYPE_CHECKING:
    from zerver.tornado.handlers import AsyncDjangoHandler

logger = logging.getLogger(__name__)

SECRET_HEADER = "X-Zulip-Event-Secret"
POLL_HEADER = "X-Zulip-Event-Poll"
WAIT_HEADER = "X-Zulip-Event-Wait"
RESULT_HEADER = "X-Zulip-Event-Result"
CANCEL_ROUTE = r"/internal/rust_event_cancel/([0-9a-f]{32})"
EVENT_PATHS = ("/api/v1/events", "/json/events")


@dataclass(frozen=True)
class EventTransport:
    port: int
    secret: str

    def authorized(self, value: str) -> bool:
        return value.isascii() and compare_digest(value, self.secret)

    async def deliver(self, token: str, response: HttpResponse) -> None:
        headers = list(response.items())
        headers.extend(
            ("Set-Cookie", cookie.OutputString()) for cookie in response.cookies.values()
        )
        metadata = orjson.dumps(
            {
                "status": response.status_code,
                "headers": headers,
            }
        )
        try:
            await AsyncHTTPClient().fetch(
                HTTPRequest(
                    f"http://127.0.0.1:{self.port}/internal/rust_event_result/{token}",
                    method="POST",
                    headers={
                        SECRET_HEADER: self.secret,
                        RESULT_HEADER: b64encode(metadata).decode("ascii"),
                        "Content-Type": "application/octet-stream",
                    },
                    body=response.content,
                    follow_redirects=False,
                    connect_timeout=2,
                    request_timeout=5,
                )
            )
        except HTTPError as error:
            if error.code != 404:
                # The events remain in the queue until the next cursor arrives.
                logger.warning("Rust event transport did not accept a poll result (%s)", error.code)


def _configured_transport() -> EventTransport | None:
    port = os.environ.get("ZULIP_RUST_EVENT_PORT")
    secret = os.environ.get("ZULIP_RUST_EVENT_TRANSPORT_SECRET")
    if port is None and secret is None:
        return None
    if port is None or not port.isdecimal() or not 1 <= int(port) <= 65535:
        raise RuntimeError("ZULIP_RUST_EVENT_PORT must name the local Rust event service port")
    if secret is None or re.fullmatch(r"[0-9a-f]{64}", secret) is None:
        raise RuntimeError("ZULIP_RUST_EVENT_TRANSPORT_SECRET must be a 32-byte hexadecimal secret")
    return EventTransport(port=int(port), secret=secret)


transport = _configured_transport()
pending_polls: dict[str, "AsyncDjangoHandler"] = {}


def transport_token(request: HTTPServerRequest) -> str | None:
    if transport is None or request.method != "GET" or request.path not in EVENT_PATHS:
        return None
    token = request.headers.get(POLL_HEADER, "")
    if transport.authorized(request.headers.get(SECRET_HEADER, "")) and re.fullmatch(
        r"[0-9a-f]{32}", token
    ):
        return token
    return None


class CancelEventPollHandler(tornado.web.RequestHandler):
    @override
    def post(self, token: str) -> None:
        if transport is None or not transport.authorized(
            self.request.headers.get(SECRET_HEADER, "")
        ):
            raise tornado.web.HTTPError(404)
        handler = pending_polls.get(token)
        if handler is not None:
            handler.cancel_event_poll()
        self.set_status(204)

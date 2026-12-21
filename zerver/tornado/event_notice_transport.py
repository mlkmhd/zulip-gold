from secrets import compare_digest
from typing import Any

import orjson
import tornado.web
from typing_extensions import override

from zerver.tornado.event_queue import get_wrapped_process_notification

NOTICE_ROUTE = "/internal/rust_event_notice"
NOTICE_SECRET_HEADER = "X-Zulip-Event-Notice-Secret"
NOTICE_QUEUE_HEADER = "X-Zulip-Event-Notice-Queue"


class EventNoticeHandler(tornado.web.RequestHandler):
    @override
    def initialize(self, queue_name: str, secret: str) -> None:
        self.queue_name = queue_name
        self.secret = secret

    @override
    def post(self) -> None:
        supplied = self.request.headers.get(NOTICE_SECRET_HEADER, "")
        if (
            self.request.remote_ip != "127.0.0.1"
            or not supplied.isascii()
            or not compare_digest(supplied, self.secret)
            or self.request.headers.get(NOTICE_QUEUE_HEADER) != self.queue_name
        ):
            raise tornado.web.HTTPError(404)
        try:
            notice = orjson.loads(self.request.body)
        except orjson.JSONDecodeError:
            raise tornado.web.HTTPError(400) from None
        if not isinstance(notice, dict):
            raise tornado.web.HTTPError(400)

        retry: bytes | None = None

        def capture_retry(queue_name: str, event: dict[str, Any]) -> None:
            nonlocal retry
            assert queue_name == self.queue_name and retry is None
            retry = orjson.dumps(event)

        get_wrapped_process_notification(self.queue_name, publish_retry=capture_retry)([notice])
        if retry is None:
            self.set_status(204)
        else:
            self.set_header("Content-Type", "application/json")
            self.write(retry)

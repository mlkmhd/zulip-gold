import tornado.web
from django.conf import settings
from django.core.handlers.base import BaseHandler
from tornado import autoreload

from zerver.lib.queue import TornadoQueueClient
from zerver.tornado.event_notice_transport import NOTICE_ROUTE, EventNoticeHandler
from zerver.tornado.event_transport import CANCEL_ROUTE, CancelEventPollHandler
from zerver.tornado.handlers import AsyncDjangoHandler


def setup_tornado_rabbitmq(queue_client: TornadoQueueClient) -> None:  # nocoverage
    # When tornado is shut down, disconnect cleanly from RabbitMQ
    autoreload.add_reload_hook(queue_client.close)


def create_tornado_application(
    *, autoreload: bool = False, notice_receiver: tuple[str, str] | None = None
) -> tornado.web.Application:
    django_handler = BaseHandler()
    django_handler.load_middleware()

    routes = [
        tornado.routing.Rule(tornado.routing.PathMatches(CANCEL_ROUTE), CancelEventPollHandler)
    ]
    if notice_receiver is not None:
        queue_name, secret = notice_receiver
        routes.append(
            tornado.routing.Rule(
                tornado.routing.PathMatches(NOTICE_ROUTE),
                EventNoticeHandler,
                dict(queue_name=queue_name, secret=secret),
            )
        )
    routes.append(
        tornado.routing.Rule(
            tornado.routing.AnyMatches(), AsyncDjangoHandler, dict(django_handler=django_handler)
        )
    )
    return tornado.web.Application(
        routes,
        debug=settings.DEBUG,
        autoreload=autoreload,
        # Disable Tornado's own request logging, since we have our own
        log_function=lambda x: None,
    )

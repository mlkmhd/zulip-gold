import os
from email.utils import parseaddr
from typing import cast

from django.conf import settings
from django.core.mail import EmailMultiAlternatives
from django.core.mail.backends.base import BaseEmailBackend
from django.core.mail.backends.smtp import EmailBackend
from django.core.mail.message import MIMEMixin, sanitize_address
from django.core.mail.utils import DNS_NAME

from zerver.lib.native_backend import load_native_contract

_smtp_backend = (
    load_native_contract("ZULIP_RUST_SMTP_TRANSPORT", "SMTP_TRANSPORT_API")
    if os.environ.get("ZULIP_RUST_SMTP_TRANSPORT") == "1"
    else None
)
_deliver_smtp = getattr(_smtp_backend, "deliver_smtp", None)


def send_smtp(connection: BaseEmailBackend, messages: list[EmailMultiAlternatives]) -> int | None:
    deliver = _deliver_smtp
    if (
        deliver is None
        or type(connection) is not EmailBackend
        or connection.fail_silently
        or connection.connection is not None
        or (connection.username and connection.password)
        or connection.ssl_keyfile
        or connection.ssl_certfile
        or len(messages) != 1
    ):
        return None

    timeout = connection.timeout
    port = connection.port
    host = connection.host
    if (
        type(timeout) not in (int, float)
        or timeout is None
        or not 0 < timeout <= 2**31 - 1
        or type(port) is not int
        or not 1 <= port <= 65535
        or not host
        or not host.isascii()
        or ":" in host  # Django accepts host:port and IPv6 spellings.
    ):
        return None

    (message,) = messages
    recipients = message.recipients()
    if len(recipients) != 1:
        return None

    encoding = message.encoding or settings.DEFAULT_CHARSET
    sender = parseaddr(sanitize_address(message.from_email, encoding))[1]
    recipient = parseaddr(sanitize_address(recipients[0], encoding))[1]
    if not sender.isascii() or not recipient.isascii():
        return None
    mime = cast("MIMEMixin", message.message())
    return deliver(
        {
            "host": host,
            "port": port,
            "hello_name": DNS_NAME.get_fqdn(),
            "timeout": timeout,
            "starttls": connection.use_tls,
            "implicit_tls": connection.use_ssl,
        },
        sender,
        recipient,
        mime.as_bytes(linesep="\r\n"),
    )

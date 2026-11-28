import hashlib
import os
from importlib import import_module
from typing import cast

from django.conf import settings
from django.db import models
from typing_extensions import override

from zerver.lib import cache
from zerver.lib.cache import cache_with_key
from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract

_rust_client_defaults = (
    import_module("_zulip_backend")
    if os.environ.get("ZULIP_RUST_MESSAGE_CLIENT_DEFAULTS") == "1"
    else None
)


_native_client_read_defaults = load_native_contract(
    "ZULIP_RUST_CLIENT_READ_DEFAULTS", "CLIENT_READ_DEFAULTS_API"
)


class Client(models.Model):
    MAX_NAME_LENGTH = 30
    id = models.AutoField(auto_created=True, primary_key=True, serialize=False, verbose_name="ID")
    name = models.CharField(max_length=MAX_NAME_LENGTH, db_index=True, unique=True)

    @override
    def __str__(self) -> str:
        return self.name

    def default_read_by_sender(self) -> bool:
        """Used to determine whether a message was sent by a full Zulip UI
        style client (and thus whether the message should be treated
        as sent by a human and automatically marked as read for the
        sender).  The purpose of this distinction is to ensure that
        message sent to the user by e.g. a Google Calendar integration
        using the user's own API key don't get marked as read
        automatically.
        """
        sending_client = self.name.lower()
        if _rust_client_defaults is not None:
            return cast(
                bool,
                _rust_client_defaults.default_read_by_sender(sending_client, settings.TEST_SUITE),
            )

        native = getattr(_native_client_read_defaults, "default_read_by_sender", None)
        if native is not None and type(sending_client) is str and sending_client.isascii():
            test_suite = settings.TEST_SUITE if sending_client == "test suite" else False
            if is_exact_runtime_type(test_suite, bool):
                return cast(bool, native(sending_client, test_suite))
            # The reference returns the configured value unchanged for this name.
            return test_suite

        return (
            sending_client
            in (
                "zulipandroid",
                "zulipios",
                "zulipdesktop",
                "zulipmobile",
                "zulipelectron",
                "zulipterminal",
                "snipe",
                "website",
                "ios",
                "android",
            )
            # Since the vast majority of messages are sent by humans
            # in Zulip, treat test suite messages as such.
            or (sending_client == "test suite" and settings.TEST_SUITE)
        )


get_client_cache: dict[str, Client] = {}


def clear_client_cache() -> None:  # nocoverage
    global get_client_cache
    get_client_cache = {}


def get_client(name: str) -> Client:
    # Accessing KEY_PREFIX through the module is necessary
    # because we need the updated value of the variable.
    cache_name = cache.KEY_PREFIX + name[0 : Client.MAX_NAME_LENGTH]
    if cache_name not in get_client_cache:
        result = get_client_remote_cache(name)
        get_client_cache[cache_name] = result
    return get_client_cache[cache_name]


def get_client_cache_key(name: str) -> str:
    return f"get_client:{hashlib.sha1(name.encode()).hexdigest()}"


@cache_with_key(get_client_cache_key, timeout=3600 * 24 * 7)
def get_client_remote_cache(name: str) -> Client:
    (client, _) = Client.objects.get_or_create(name=name[0 : Client.MAX_NAME_LENGTH])
    return client

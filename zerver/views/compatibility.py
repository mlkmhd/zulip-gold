from django.http import HttpRequest, HttpResponse
from django.utils.translation import gettext as _

from zerver.lib.compatibility import find_mobile_os, version_lt
from zerver.lib.exceptions import JsonableError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.user_agent import parse_user_agent, using_default_user_agent_pattern

# Zulip Mobile release 16.2.96 was made 2018-08-22.  It fixed a
# bug in our Android code that causes spammy, obviously-broken
# notifications once the "remove_push_notification" feature is
# enabled on the user's Zulip server.
android_min_app_version = "16.2.96"

_reference_find_mobile_os = find_mobile_os
_reference_version_lt = version_lt
_reference_parse_user_agent = parse_user_agent
_compatibility_backend = load_native_contract(
    "ZULIP_RUST_GLOBAL_MOBILE_COMPATIBILITY", "RAW_GLOBAL_MOBILE_COMPATIBILITY_API"
)
_classify_compatibility = getattr(_compatibility_backend, "rejects_mobile_user_agent", None)


def check_global_compatibility(request: HttpRequest) -> HttpResponse:
    if "User-Agent" not in request.headers:
        raise JsonableError(_("User-Agent header missing from request"))

    # This string should not be tagged for translation, since old
    # clients are checking for an extra string.
    legacy_compatibility_error_message = "Client is too old"
    value = request.headers["User-Agent"]
    rejected = None
    if (
        _classify_compatibility is not None
        and parse_user_agent is _reference_parse_user_agent
        and using_default_user_agent_pattern()
        and find_mobile_os is _reference_find_mobile_os
        and version_lt is _reference_version_lt
        and android_min_app_version == "16.2.96"
    ):
        rejected = _classify_compatibility(value)
    if rejected is None:
        user_agent = parse_user_agent(value)
        rejected = user_agent["name"] == "ZulipInvalid" or (
            user_agent["name"] == "ZulipMobile"
            and find_mobile_os(value) == "android"
            and version_lt(user_agent["version"], android_min_app_version)
        )
    if rejected:
        raise JsonableError(legacy_compatibility_error_message)
    return json_success(request)

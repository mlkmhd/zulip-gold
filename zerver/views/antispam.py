import logging
from datetime import timedelta
from os import environ
from typing import cast

from altcha.v1 import ChallengeOptions, create_challenge
from django.conf import settings
from django.http import HttpRequest, HttpResponseBase
from django.utils.timezone import now as timezone_now
from django.utils.translation import gettext as _

from zerver.lib.captcha import captcha_enabled
from zerver.lib.exceptions import JsonableError
from zerver.lib.native_backend import load_native_contract
from zerver.lib.response import json_success
from zerver.lib.typed_endpoint import typed_endpoint_without_parameters

_native_flag = "ZULIP_RUST_ANTISPAM_CHALLENGE"
_native_backend = (
    load_native_contract(_native_flag, "ANTISPAM_CHALLENGE_API")
    if environ.get(_native_flag) == "1"
    else None
)
_create_native_challenge = getattr(_native_backend, "create_antispam_challenge", None)


@typed_endpoint_without_parameters
def get_challenge(
    request: HttpRequest,
) -> HttpResponseBase:
    if not captcha_enabled():  # nocoverage
        raise JsonableError(_("Challenges are not enabled."))

    now = timezone_now()
    expires = now + timedelta(minutes=1)
    try:
        expires_timestamp = expires.timestamp()
        # ALTCHA accepts a byte string in custom settings as well as a text key.
        key = cast("str | bytes", settings.ALTCHA_HMAC_KEY)
        if _create_native_challenge is None:
            data = create_challenge(
                ChallengeOptions(hmac_key=key, max_number=500000, expires=expires)
            ).to_dict()
        else:
            secret = key.encode() if isinstance(key, str) else key
            data = _create_native_challenge(secret, int(expires_timestamp))
        session_challenges = request.session.get("altcha_challenges", [])
        # We prune out expired challenges not for correctness (the
        # expiration is validated separately) but to prevent this from
        # growing without bound
        session_challenges = [(c, e) for (c, e) in session_challenges if e > now.timestamp()]
        request.session["altcha_challenges"] = [
            *session_challenges,
            (data["challenge"], expires_timestamp),
        ]
        return json_success(request, data=data)
    except Exception:  # nocoverage
        logging.exception("Error while generating challenge")
        raise JsonableError(_("Failed to generate challenge"))

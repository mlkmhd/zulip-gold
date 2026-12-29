"""Stage the authenticated Slack import transport in Rust when configured."""

import io
import json
import os
import subprocess
from collections.abc import Mapping

import requests

SLACK_API_PREFIX = "https://slack.com/api/"


def native_slack_request(
    url: str,
    token: str,
    params: Mapping[str, int | str],
    *,
    pagination: tuple[str, int, bool] | None = None,
) -> requests.Response | None:
    if not url.startswith(SLACK_API_PREFIX):
        return None
    endpoint = url.removeprefix(SLACK_API_PREFIX)
    request: dict[str, object] = {
        "endpoint": endpoint,
        "token": token,
        "query": [(name, str(value)) for name, value in params.items()],
    }
    if pagination is not None:
        member, limit, stop_when_limited = pagination
        request["pagination"] = {
            "member": member,
            "limit": limit,
            "stop_when_limited": stop_when_limited,
        }
    raw = _run_native_slack_api(request)
    if raw is None:
        return None
    header, separator, body = raw.partition(b"\n")
    if not separator:
        return None
    try:
        metadata = json.loads(header)
    except (UnicodeDecodeError, json.JSONDecodeError):
        return None
    if not isinstance(metadata, dict) or type(metadata.get("status")) is not int:
        return None

    response = requests.Response()
    response.status_code = metadata["status"]
    response.url = url
    response.raw = io.BytesIO(body)
    for key, name in (
        ("content_type", "Content-Type"),
        ("retry_after", "Retry-After"),
        ("oauth_scopes", "X-OAuth-Scopes"),
    ):
        if isinstance(value := metadata.get(key), str):
            response.headers[name] = value
    response.encoding = requests.utils.get_encoding_from_headers(response.headers)
    return response


def native_slack_token_scopes(token: str, required_scopes: set[str]) -> dict[str, object] | None:
    raw = _run_native_slack_api(
        {"token": token, "required": sorted(required_scopes)}, "validate-token"
    )
    if raw is None:
        return None
    try:
        response = json.loads(raw)
    except (UnicodeDecodeError, json.JSONDecodeError):
        return None
    return response if isinstance(response, dict) else None


def _run_native_slack_api(request: dict[str, object], *args: str) -> bytes | None:
    binary = os.environ.get("ZULIP_RUST_SLACK_API_BIN")
    if not binary:
        return None
    try:
        result = subprocess.run(
            [binary, *args],
            input=json.dumps(request).encode(),
            capture_output=True,
            check=False,
        )
    except OSError:
        return None
    return result.stdout if result.returncode == 0 else None

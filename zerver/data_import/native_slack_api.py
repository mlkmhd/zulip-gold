"""Stage the authenticated Slack import transport in Rust when configured."""

import io
import json
import os
import subprocess
from collections.abc import Mapping
from pathlib import Path
from tempfile import TemporaryDirectory

import requests
from requests.adapters import DEFAULT_CA_BUNDLE_PATH
from requests.utils import select_proxy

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
    return _native_response(url, _run_native_slack_api(request))


def _native_response(url: str, raw: bytes | None) -> requests.Response | None:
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


def _media_request(
    url: str, session: requests.Session, proxy: str | None, hosts: tuple[str, ...]
) -> dict[str, object] | None:
    if not proxy or not url.startswith(tuple(f"https://{host}/" for host in hosts)):
        return None
    outgoing = session.merge_environment_settings(url, {}, stream=True, verify=None, cert=None)
    verify = outgoing["verify"]
    if (
        outgoing["cert"] is not None
        or select_proxy(url, outgoing["proxies"]) != proxy
        or (verify is not True and not isinstance(verify, str))
    ):
        return None
    ca_file = DEFAULT_CA_BUNDLE_PATH if verify is True else verify
    return {"url": url, "proxy": proxy, "ca_file": ca_file}


def native_slack_avatar(url: str, session: requests.Session, proxy: str | None) -> bytes | None:
    request = _media_request(url, session, proxy, ("ca.slack-edge.com",))
    if request is None:
        return None
    raw = _run_native_slack_api(request, "download-avatar")
    if raw is None:
        return None
    header, separator, body = raw.partition(b"\n")
    if not separator:
        return None
    try:
        metadata = json.loads(header)
    except (UnicodeDecodeError, json.JSONDecodeError):
        return None
    if not isinstance(metadata, dict) or metadata.get("status") != 200 or not body:
        return None
    return body


def native_slack_image(
    url: str, session: requests.Session, proxy: str | None
) -> requests.Response | None:
    request = _media_request(url, session, proxy, ("emoji.slack-edge.com", "a.slack-edge.com"))
    if request is None:
        return None
    response = _native_response(url, _run_native_slack_api(request, "download-image"))
    if response is None or response.status_code != 200:
        return None
    return response


def native_slack_attachment(
    url: str, session: requests.Session, proxy: str | None, destination: Path
) -> bool:
    binary = os.environ.get("ZULIP_RUST_SLACK_API_BIN")
    if not binary:
        return False
    request = _media_request(url, session, proxy, ("files.slack.com",))
    if request is None:
        return False
    try:
        destination.parent.mkdir(parents=True, exist_ok=True)
        with TemporaryDirectory(dir=destination.parent) as directory:
            temporary = Path(directory) / "attachment"
            with temporary.open("wb") as output:
                result = subprocess.run(
                    [binary, "download-attachment"],
                    input=json.dumps(request).encode(),
                    stdout=output,
                    stderr=subprocess.DEVNULL,
                    check=False,
                )
            if result.returncode != 0:
                return False
            temporary.replace(destination)
    except OSError:
        return False
    return True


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

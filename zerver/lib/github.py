import json
import logging
from collections.abc import Callable
from os import environ
from typing import Any

import requests

from zerver.lib.cache import cache_with_key
from zerver.lib.native_backend import load_native_contract
from zerver.lib.outgoing_http import OutgoingSession

logger = logging.getLogger(__name__)

_flag = "ZULIP_RUST_DESKTOP_DOWNLOAD_LINK"
_contract = "DESKTOP_DOWNLOAD_LINK_API"
_backend = load_native_contract(_flag, _contract) if environ.get(_flag) == "1" else None
_download_link_native: (
    Callable[
        [str, Callable[[str], str], Callable[[str], bool], Callable[[str, str], str]], str | None
    ]
    | None
) = (
    getattr(_backend, "desktop_download_link", None)
    if getattr(_backend, _contract, None) == 1
    else None
)


class GithubSession(OutgoingSession):
    def __init__(self, **kwargs: Any) -> None:
        super().__init__(role="github", timeout=5, **kwargs)


def get_latest_github_release_version_for_repo(repo: str) -> str:
    api_url = f"https://api.github.com/repos/zulip/{repo}/releases/latest"
    try:
        return GithubSession().get(api_url).json()["tag_name"]
    except (requests.RequestException, json.JSONDecodeError, KeyError):
        logger.exception(
            "Unable to fetch the latest release version from GitHub %s", api_url, stack_info=True
        )
        return ""


def verify_release_download_link(link: str) -> bool:
    try:
        GithubSession().head(link).raise_for_status()
        return True
    except requests.RequestException:
        logger.error("App download link is broken %s", link)
        return False


PLATFORM_TO_SETUP_FILE = {
    "linux": "Zulip-{version}-x86_64.AppImage",
    "mac": "Zulip-{version}-arm64.dmg",
    "mac-intel": "Zulip-{version}-x64.dmg",
    "mac-arm64": "Zulip-{version}-arm64.dmg",
    "windows": "Zulip-Web-Setup-{version}.exe",
}


class InvalidPlatformError(Exception):
    pass


def _format_download_link(platform: str, tag: str) -> str:
    version = tag.removeprefix("v")
    setup_file = PLATFORM_TO_SETUP_FILE[platform].format(version=version)
    return f"https://desktop-download.zulip.com/v{version}/{setup_file}"


@cache_with_key(lambda platform: f"download_link:{platform}", timeout=60 * 30)
def get_latest_github_release_download_link_for_platform(platform: str) -> str:
    if _download_link_native is not None and type(platform) is str and platform.isascii():
        native_link = _download_link_native(
            platform,
            get_latest_github_release_version_for_repo,
            verify_release_download_link,
            _format_download_link,
        )
        if native_link is None:
            raise InvalidPlatformError
        return native_link

    if platform not in PLATFORM_TO_SETUP_FILE:
        raise InvalidPlatformError

    latest_version = get_latest_github_release_version_for_repo("zulip-desktop")
    if latest_version:
        link = _format_download_link(platform, latest_version)
        if verify_release_download_link(link):
            return link
    return "https://github.com/zulip/zulip-desktop/releases/latest"

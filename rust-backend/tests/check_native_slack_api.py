# ruff: noqa: INP001
"""Check the Slack import transport against a disposable HTTPS provider."""

import json
import os
import socket
import ssl
import subprocess
import sys
from pathlib import Path
from socketserver import BaseRequestHandler, TCPServer
from tempfile import TemporaryDirectory
from threading import Thread
from unittest.mock import patch

TOKEN = "xoxb-slack-import-fixture"
AVATAR_BYTES = b"\x89PNG\r\n\x1a\nslack-avatar-fixture"
ATTACHMENT_BYTES = bytes(range(256)) * 600


class Provider(TCPServer):
    def __init__(self, context: ssl.SSLContext) -> None:
        self.context = context
        self.requests: list[tuple[bytes, dict[bytes, bytes]]] = []
        super().__init__(("127.0.0.1", 0), ProviderRequest)


class ProviderRequest(BaseRequestHandler):
    server: Provider
    request: socket.socket

    def handle(self) -> None:
        self.request.settimeout(5)
        with self.request.makefile("rb") as proxy:
            method, destination, _ = proxy.readline().split()
            assert method == b"CONNECT"
            assert destination in {
                b"slack.com:443",
                b"ca.slack-edge.com:443",
                b"files.slack.com:443",
                b"emoji.slack-edge.com:443",
                b"a.slack-edge.com:443",
            }
            proxy_headers = {
                name.strip().lower(): value.strip()
                for name, value in (line.split(b":", 1) for line in iter(proxy.readline, b"\r\n"))
            }
            if destination != b"slack.com:443":
                assert proxy_headers[b"x-smokescreen-role"] == b"data_import"
        self.request.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
        with (
            self.server.context.wrap_socket(self.request, server_side=True) as connection,
            connection.makefile("rb") as request,
        ):
            method, path, _ = request.readline().split()
            assert method == b"GET"
            headers = {
                name.strip().lower(): value.strip()
                for name, value in (line.split(b":", 1) for line in iter(request.readline, b"\r\n"))
            }
            self.server.requests.append((path, headers))
            content_type = b"application/json; charset=utf-8"
            if destination == b"ca.slack-edge.com:443":
                assert b"authorization" not in headers
                content_type = b"image/png"
                if path == b"/avatar-fixture-512":
                    status, extra, body = b"200 OK", b"", AVATAR_BYTES
                else:
                    assert path == b"/avatar-redirect-512"
                    status, extra, body = b"302 Found", b"Location: /avatar-fixture-512\r\n", b""
            elif destination == b"files.slack.com:443":
                assert b"authorization" not in headers
                content_type = b"application/octet-stream"
                if path == b"/attachment-fixture":
                    status, extra, body = b"200 OK", b"", ATTACHMENT_BYTES
                else:
                    assert path == b"/attachment-redirect"
                    status = b"302 Found"
                    extra = b"Location: /attachment-fixture\r\n"
                    body = b"redirect details"
            elif destination in {b"emoji.slack-edge.com:443", b"a.slack-edge.com:443"}:
                assert b"authorization" not in headers
                assert path == b"/image-fixture"
                content_type = b"image/png"
                status, extra, body = b"200 OK", b"", AVATAR_BYTES
            elif (
                path == b"/api/users.list?limit=2"
                and sum(previous == path for previous, _ in self.server.requests) > 1
            ):
                status = b"200 OK"
                extra = b""
                body = b'{"ok":true,"members":[{"id":"U1"}],"response_metadata":{"next_cursor":"page+/="}}'
            elif path == b"/api/users.list?limit=2&cursor=page%2B%2F%3D":
                status = b"200 OK"
                extra = b""
                body = b'{"ok":true,"members":[{"id":"U2"}]}'
            elif path == b"/api/users.list?limit=2":
                status = b"429 Too Many Requests"
                extra = b"Retry-After: 0\r\n"
                body = b'{"ok":false,"error":"ratelimited"}'
            elif path.startswith(b"/api/users.list"):
                status = b"429 Too Many Requests"
                extra = b"Retry-After: 3\r\n"
                body = b'{"ok":false,"error":"ratelimited"}'
            else:
                status = b"200 OK"
                extra = b"X-OAuth-Scopes: users:read,users:read.email\r\n"
                body = b'{"ok":true}'
            connection.sendall(
                b"HTTP/1.1 "
                + status
                + b"\r\nContent-Type: "
                + content_type
                + b"\r\n"
                + b"Content-Length: "
                + str(len(body)).encode()
                + b"\r\n"
                + b"Connection: close\r\n"
                + extra
                + b"\r\n"
                + body
            )


def main() -> None:
    binary = Path(sys.argv[1]).resolve()
    with TemporaryDirectory() as work:
        certificate = Path(work) / "certificate.pem"
        key = Path(work) / "key.pem"
        subprocess.run(
            [
                "openssl",
                "req",
                "-x509",
                "-nodes",
                "-newkey",
                "rsa:2048",
                "-days",
                "1",
                "-subj",
                "/CN=slack.com",
                "-addext",
                "subjectAltName=DNS:slack.com,DNS:ca.slack-edge.com,DNS:files.slack.com,DNS:emoji.slack-edge.com,DNS:a.slack-edge.com",
                "-keyout",
                key,
                "-out",
                certificate,
            ],
            check=True,
            capture_output=True,
        )
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(certificate, key)
        with Provider(context) as server:
            thread = Thread(target=server.serve_forever, daemon=True)
            thread.start()
            proxy = f"http://127.0.0.1:{server.server_address[1]}"
            env = {
                **os.environ,
                "HTTPS_PROXY": proxy,
                "https_proxy": proxy,
                "NO_PROXY": "",
                "no_proxy": "",
                "CURL_CA_BUNDLE": str(certificate),
            }
            try:
                for endpoint, query, expected_status in (
                    ("api.test", [], 200),
                    ("users.list", [("limit", "200"), ("cursor", "next+/=")], 429),
                ):
                    result = subprocess.run(
                        [binary],
                        input=json.dumps(
                            {"endpoint": endpoint, "token": TOKEN, "query": query}
                        ).encode(),
                        check=True,
                        capture_output=True,
                        env=env,
                    )
                    header, _, body = result.stdout.partition(b"\n")
                    metadata = json.loads(header)
                    assert metadata["status"] == expected_status
                    assert metadata["content_type"] == "application/json; charset=utf-8"
                    if expected_status == 200:
                        assert metadata["oauth_scopes"] == "users:read,users:read.email"
                        assert json.loads(body)["ok"]
                    else:
                        assert metadata["retry_after"] == "3"
                        assert json.loads(body)["error"] == "ratelimited"
                assert server.requests[0][0] == b"/api/api.test"
                assert server.requests[1][0] == b"/api/users.list?limit=200&cursor=next%2B%2F%3D"
                paginated = subprocess.run(
                    [binary],
                    input=json.dumps(
                        {
                            "endpoint": "users.list",
                            "token": TOKEN,
                            "pagination": {"member": "members", "limit": 2},
                        }
                    ).encode(),
                    check=True,
                    capture_output=True,
                    env=env,
                )
                header, _, body = paginated.stdout.partition(b"\n")
                assert json.loads(header)["status"] == 200
                assert json.loads(body) == {"ok": True, "members": [{"id": "U1"}, {"id": "U2"}]}
                assert [path for path, _ in server.requests[2:5]] == [
                    b"/api/users.list?limit=2",
                    b"/api/users.list?limit=2",
                    b"/api/users.list?limit=2&cursor=page%2B%2F%3D",
                ]
                limited = subprocess.run(
                    [binary],
                    input=json.dumps(
                        {
                            "endpoint": "users.list",
                            "token": TOKEN,
                            "pagination": {
                                "member": "members",
                                "limit": 200,
                                "stop_when_limited": True,
                            },
                        }
                    ).encode(),
                    check=True,
                    capture_output=True,
                    env=env,
                )
                header, _, body = limited.stdout.partition(b"\n")
                assert json.loads(header)["status"] == 429
                assert json.loads(body)["error"] == "ratelimited"
                before = len(server.requests)
                for token, required, expected in (
                    (TOKEN, ["users:read.email"], {"result": "authorized"}),
                    (
                        TOKEN,
                        ["team:read", "emoji:read"],
                        {"result": "missing_scopes", "required": ["emoji:read", "team:read"]},
                    ),
                    (TOKEN, [], {"result": "empty_scopes"}),
                    ("xoxp-synthetic", [], {"result": "user_token"}),
                    ("invalid-fixture", ["users:read"], {"result": "invalid_token"}),
                ):
                    result = subprocess.run(
                        [binary, "validate-token"],
                        input=json.dumps({"token": token, "required": required}).encode(),
                        check=True,
                        capture_output=True,
                        env=env,
                    )
                    assert json.loads(result.stdout) == expected
                assert [path for path, _ in server.requests[before:]] == [
                    b"/api/api.test",
                    b"/api/api.test",
                ]
                before = len(server.requests)
                for path, status, expected_body in (
                    ("avatar-fixture-512", 200, AVATAR_BYTES),
                    ("avatar-redirect-512", 302, b""),
                ):
                    result = subprocess.run(
                        [binary, "download-avatar"],
                        input=json.dumps(
                            {
                                "url": f"https://ca.slack-edge.com/{path}",
                                "proxy": proxy,
                                "ca_file": str(certificate),
                            }
                        ).encode(),
                        check=True,
                        capture_output=True,
                        env=env,
                    )
                    header, _, body = result.stdout.partition(b"\n")
                    assert json.loads(header)["status"] == status
                    assert body == expected_body
                assert [path for path, _ in server.requests[before:]] == [
                    b"/avatar-fixture-512",
                    b"/avatar-redirect-512",
                ]
                before = len(server.requests)
                for path in ("attachment-fixture", "attachment-redirect"):
                    result = subprocess.run(
                        [binary, "download-attachment"],
                        input=json.dumps(
                            {
                                "url": f"https://files.slack.com/{path}",
                                "proxy": proxy,
                                "ca_file": str(certificate),
                            }
                        ).encode(),
                        check=False,
                        capture_output=True,
                        env=env,
                    )
                    if path == "attachment-fixture":
                        assert result.returncode == 0 and result.stdout == ATTACHMENT_BYTES
                    else:
                        assert result.returncode != 0
                assert [path for path, _ in server.requests[before:]] == [
                    b"/attachment-fixture",
                    b"/attachment-redirect",
                ]
                for host in ("emoji.slack-edge.com", "a.slack-edge.com"):
                    result = subprocess.run(
                        [binary, "download-image"],
                        input=json.dumps(
                            {
                                "url": f"https://{host}/image-fixture",
                                "proxy": proxy,
                                "ca_file": str(certificate),
                            }
                        ).encode(),
                        check=True,
                        capture_output=True,
                        env=env,
                    )
                    header, _, body = result.stdout.partition(b"\n")
                    assert json.loads(header)["status"] == 200
                    assert json.loads(header)["content_type"] == "image/png"
                    assert body == AVATAR_BYTES
                if "--python-adapter" in sys.argv:
                    import requests

                    from zerver.data_import.native_slack_api import (
                        native_slack_attachment,
                        native_slack_avatar,
                        native_slack_image,
                        native_slack_request,
                        native_slack_token_scopes,
                    )

                    with patch.dict("os.environ", {**env, "ZULIP_RUST_SLACK_API_BIN": str(binary)}):
                        with requests.Session() as session:
                            session.trust_env = False
                            session.proxies["https"] = proxy
                            session.verify = str(certificate)
                            assert (
                                native_slack_avatar(
                                    "https://ca.slack-edge.com/avatar-fixture-512", session, proxy
                                )
                                == AVATAR_BYTES
                            )
                            assert (
                                native_slack_avatar(
                                    "https://ca.slack-edge.com/avatar-redirect-512", session, proxy
                                )
                                is None
                            )
                            destination = Path(work) / "imported" / "attachment.bin"
                            assert native_slack_attachment(
                                "https://files.slack.com/attachment-fixture",
                                session,
                                proxy,
                                destination,
                            )
                            assert destination.read_bytes() == ATTACHMENT_BYTES
                            assert not native_slack_attachment(
                                "https://files.slack.com/attachment-redirect",
                                session,
                                proxy,
                                destination,
                            )
                            assert destination.read_bytes() == ATTACHMENT_BYTES
                            assert list(destination.parent.iterdir()) == [destination]
                            image = native_slack_image(
                                "https://emoji.slack-edge.com/image-fixture", session, proxy
                            )
                            assert image is not None
                            assert image.headers["Content-Type"] == "image/png"
                            assert b"".join(image.iter_content(chunk_size=8)) == AVATAR_BYTES
                        response = native_slack_request(
                            "https://slack.com/api/users.list", TOKEN, {"limit": 200}
                        )
                        assert response is not None
                        assert response.status_code == 429
                        assert response.headers["retry-after"] == "3"
                        assert response.json()["error"] == "ratelimited"
                        combined = native_slack_request(
                            "https://slack.com/api/users.list",
                            TOKEN,
                            {},
                            pagination=("members", 2, False),
                        )
                        assert combined is not None
                        assert combined.json()["members"] == [{"id": "U1"}, {"id": "U2"}]
                        assert native_slack_token_scopes(TOKEN, {"users:read"}) == {
                            "result": "authorized"
                        }
                assert all(
                    headers[b"authorization"] == b"Bearer " + TOKEN.encode()
                    for path, headers in server.requests
                    if path.startswith(b"/api/")
                )
            finally:
                server.shutdown()
                thread.join()
    print(
        "Rust verified Slack HTTPS, OAuth scope validation, paginated results, and rate-limit recovery."
    )


if __name__ == "__main__":
    main()

# ruff: noqa: INP001
"""Verify a staged initial-password link with Django's password reset checker."""

import json
import sys
from datetime import datetime, timezone
from pathlib import Path
from types import SimpleNamespace
from urllib.parse import urlsplit

from django.conf import settings
from django.contrib.auth.tokens import PasswordResetTokenGenerator
from django.utils.http import urlsafe_base64_decode


def main() -> None:
    secret_file, account_file, response_file = map(Path, sys.argv[1:])
    settings.configure(SECRET_KEY=secret_file.read_text().rstrip("\r\n"))
    account = json.loads(account_file.read_text())
    response = json.loads(response_file.read_text())
    uid, token = urlsplit(response["redirect"]).path.strip("/").split("/")[-2:]
    assert urlsafe_base64_decode(uid).decode() == str(account["id"])
    user = SimpleNamespace(
        pk=account["id"],
        password=account["password"],
        last_login=(
            datetime.fromisoformat(account["last_login"]).astimezone(timezone.utc)
            if account["last_login"]
            else None
        ),
        email=account["email"],
        get_email_field_name=lambda: "email",
    )
    generator = PasswordResetTokenGenerator()
    assert generator.check_token(user, token)
    user.password = "changed-password-fixture"
    assert not generator.check_token(user, token)


if __name__ == "__main__":
    main()

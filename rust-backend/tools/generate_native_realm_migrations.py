"""Run in the reference checkout's Django shell against the baseline database."""

# ruff: noqa: INP001

import hashlib
import json

from django.db import connection

from version import ZULIP_VERSION
from zerver.lib.migration_status import parse_migration_status


def main() -> None:
    with connection.cursor() as cursor:
        cursor.execute("SELECT DISTINCT app, name FROM zulip.django_migrations")
        ledger = sorted(cursor.fetchall())

    ledger_contents = json.dumps(ledger, ensure_ascii=False, separators=(",", ":")).encode()
    manifest = {
        "applied_ledger_sha256": list(hashlib.sha256(ledger_contents).digest()),
        "status": {
            "zulip_version": ZULIP_VERSION,
            "migrations_by_app": parse_migration_status(),
        },
    }
    print(json.dumps(manifest, indent=2))


if __name__ == "__main__":
    main()

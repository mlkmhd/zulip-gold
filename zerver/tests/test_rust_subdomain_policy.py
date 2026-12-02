from pathlib import Path
from tempfile import TemporaryDirectory

import orjson
from django.core.management import call_command
from django.core.management.base import CommandError
from django.test import SimpleTestCase

from zerver.lib.name_restrictions import GENERIC_RESERVED_SUBDOMAINS, ZULIP_RESERVED_SUBDOMAINS


class RustSubdomainPolicyTest(SimpleTestCase):
    def test_export_uses_current_settings_and_private_file(self) -> None:
        with TemporaryDirectory() as working_dir:
            destination = Path(working_dir) / "policy.json"
            with self.settings(
                ROOT_DOMAIN_LANDING_PAGE=True,
                SOCIAL_AUTH_SUBDOMAIN="current-auth",
                SELF_HOSTING_MANAGEMENT_SUBDOMAIN=None,
                CORPORATE_ENABLED=False,
            ):
                call_command("export_rust_subdomain_policy", destination)
            expected = {
                "format": 1,
                "root_landing_page": True,
                "social_auth_name": "current-auth",
                "self_hosting_management_name": None,
                "corporate": False,
                "zulip_names": sorted(ZULIP_RESERVED_SUBDOMAINS),
                "generic_names": sorted(GENERIC_RESERVED_SUBDOMAINS),
            }
            self.assertEqual(orjson.loads(destination.read_bytes()), expected)
            self.assertEqual(destination.stat().st_mode & 0o777, 0o600)
            with self.settings(
                ROOT_DOMAIN_LANDING_PAGE=False,
                SOCIAL_AUTH_SUBDOMAIN=None,
                SELF_HOSTING_MANAGEMENT_SUBDOMAIN="current-management",
                CORPORATE_ENABLED=True,
            ):
                call_command("export_rust_subdomain_policy", destination)
            expected.update(
                root_landing_page=False,
                social_auth_name=None,
                self_hosting_management_name="current-management",
                corporate=True,
            )
            self.assertEqual(orjson.loads(destination.read_bytes()), expected)
            self.assertEqual(list(destination.parent.iterdir()), [destination])

    def test_output_failure_preserves_existing_destination(self) -> None:
        with TemporaryDirectory() as working_dir:
            destination = Path(working_dir) / "existing-directory"
            destination.mkdir()
            with self.assertRaisesRegex(CommandError, "Unable to write the realm subdomain policy"):
                call_command("export_rust_subdomain_policy", destination)
            self.assertTrue(destination.is_dir())
            self.assertEqual(list(destination.parent.iterdir()), [destination])

import sys
from argparse import ArgumentParser
from typing import Any

from typing_extensions import override

from zerver.lib.management import ZulipBaseCommand
from zerver.lib.native_backend import load_native_contract
from zerver.models import Realm

_rust_realm_list = load_native_contract("ZULIP_RUST_REALM_LIST_DISPLAY", "REALM_LIST_DISPLAY_API")
_rust_format_summary = getattr(_rust_realm_list, "format_prepared_realm_summary", None)
_rust_format_setting = getattr(_rust_realm_list, "format_prepared_realm_setting", None)


def _format_summary(realm_id: int | str, string_id: str, name: str, domain: str) -> str:
    if _rust_format_summary is not None:
        rendered = _rust_format_summary(realm_id, string_id, name, domain)
        if isinstance(rendered, str):
            return rendered
    return f"{realm_id:<5} {string_id:<20} {name!s:<30} {domain:<50}"


def _format_setting(key: str, value: object) -> str:
    # Preserve __format__ for the variety of Python values on a Realm.
    rendered_value = format(value)
    if _rust_format_setting is not None:
        rendered = _rust_format_setting(key, rendered_value)
        if isinstance(rendered, str):
            return rendered
    return f"{key:<40} {rendered_value}"


class Command(ZulipBaseCommand):
    help = """List realms in the server and it's configuration settings(optional).

Usage examples:

./manage.py list_realms
./manage.py list_realms --all"""

    @override
    def add_arguments(self, parser: ArgumentParser) -> None:
        parser.add_argument(
            "--all", action="store_true", help="Print all the configuration settings of the realms."
        )

    @override
    def handle(self, *args: Any, **options: Any) -> None:
        realms = Realm.objects.all()

        deactivated = False

        if not options["all"]:
            print(_format_summary("id", "string_id", "name", "domain"))
            print(_format_summary("--", "---------", "----", "------"))

            for realm in realms:
                display_string_id = realm.string_id if realm.string_id != "" else "''"
                if realm.deactivated:
                    print(
                        self.style.ERROR(
                            _format_summary(realm.id, display_string_id, realm.name, realm.url)
                        )
                    )
                    deactivated = True
                else:
                    print(_format_summary(realm.id, display_string_id, realm.name, realm.url))
            if deactivated:
                print(self.style.WARNING("\nRed rows represent deactivated realms."))
            sys.exit(0)

        # The remaining code path is the --all case.
        identifier_attributes = ["id", "name", "string_id"]
        for realm in realms:
            # Start with just all the fields on the object, which is
            # hacky but doesn't require any work to maintain.
            realm_dict = vars(realm).copy()
            # Remove a field that is confusingly useless
            del realm_dict["_state"]

            # This is not an attribute of realm strictly speaking, but valuable info to include.
            realm_dict["authentication_methods"] = str(realm.authentication_methods_dict())

            for key in identifier_attributes:
                if realm.deactivated:
                    print(self.style.ERROR(_format_setting(key, realm_dict[key])))
                    deactivated = True
                else:
                    print(_format_setting(key, realm_dict[key]))

            for key, value in sorted(realm_dict.items()):
                if key not in identifier_attributes:
                    if realm.deactivated:
                        print(self.style.ERROR(_format_setting(key, value)))
                    else:
                        print(_format_setting(key, value))
            print("-" * 80)

        if deactivated:
            print(self.style.WARNING("\nRed is used to highlight deactivated realms."))

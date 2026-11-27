from typing import cast
from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.lib import native_user_directory
from zerver.lib.users import APIUserDict


class UserDirectoryResponseRustTest(SimpleTestCase):
    def test_wraps_only_prepared_rows_in_order_without_copying(self) -> None:
        if native_user_directory._assemble_prepared_response is None:
            self.skipTest("Rust prepared user-directory response unavailable")
        first = cast("APIUserDict", {"user_id": 2, "full_name": "کاربر"})
        second = cast("APIUserDict", {"user_id": 1, "full_name": "Other"})
        prepared = {2: first, 1: second}
        combined = native_user_directory.assemble_response(prepared, None)
        assert combined is not None
        items = combined["members"]
        self.assertEqual(items, [first, second])
        self.assertIs(items[0], first)
        target = native_user_directory.assemble_response(prepared, 1)
        assert target is not None
        self.assertIs(target["user"], second)
        self.assertIsNone(native_user_directory.assemble_response(prepared, 3))
        self.assertEqual(native_user_directory.assemble_response({}, None), {"members": []})

    def test_missing_extension_defers_to_python(self) -> None:
        with patch.object(native_user_directory, "_assemble_prepared_response", None):
            self.assertIsNone(native_user_directory.assemble_response({}, None))

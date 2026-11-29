import json
from dataclasses import asdict
from unittest.mock import patch

from django.db import connection
from django.test.utils import CaptureQueriesContext

from zerver.lib import native_group_payload
from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.user_groups import user_groups_in_realm_serialized


class RealmGroupPayloadRustTest(ZulipTestCase):
    def test_prepared_groups_keep_exact_registration_bytes_and_query_count(self) -> None:
        backend = native_group_payload._payload_backend
        if backend is None or native_group_payload._backend is not None:
            self.skipTest("Compatible default group path is unavailable")
        realm = self.example_user("hamlet").realm
        for include_deactivated in (False, True):
            for include_anonymous in (False, True):
                with (
                    patch.object(native_group_payload, "_payload_backend", None),
                    CaptureQueriesContext(connection) as python_queries,
                ):
                    expected = user_groups_in_realm_serialized(
                        realm,
                        include_deactivated_groups=include_deactivated,
                        fetch_anonymous_group_membership=include_anonymous,
                    )
                with (
                    patch.object(
                        backend,
                        "assemble_realm_group_payload",
                        wraps=backend.assemble_realm_group_payload,
                    ) as native,
                    CaptureQueriesContext(connection) as rust_queries,
                ):
                    actual = user_groups_in_realm_serialized(
                        realm,
                        include_deactivated_groups=include_deactivated,
                        fetch_anonymous_group_membership=include_anonymous,
                    )
                native.assert_called_once()
                self.assert_length(
                    rust_queries.captured_queries, len(python_queries.captured_queries)
                )
                self.assertEqual(json.dumps(asdict(actual)), json.dumps(asdict(expected)))

    def test_native_projection_declines_incompatible_schema_without_mutating_source(self) -> None:
        backend = native_group_payload._payload_backend
        if backend is None or native_group_payload._backend is not None:
            self.skipTest("Compatible default group path is unavailable")
        realm = self.example_user("hamlet").realm
        with patch.object(native_group_payload, "_payload_backend", None):
            expected = user_groups_in_realm_serialized(realm, include_deactivated_groups=False)
        with (
            patch.object(backend, "realm_group_payload_permission_fields", return_value=[]),
            patch.object(backend, "assemble_realm_group_payload") as native,
        ):
            actual = user_groups_in_realm_serialized(realm, include_deactivated_groups=False)
        native.assert_not_called()
        self.assertEqual(actual, expected)

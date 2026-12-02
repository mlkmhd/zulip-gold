from datetime import timedelta
from unittest.mock import patch

import orjson
from django.utils.timezone import now as timezone_now

from zerver.lib import export
from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.timestamp import datetime_to_timestamp
from zerver.models import RealmExport


class RealmExportRowsRustTest(ZulipTestCase):
    def test_admin_list_matches_fallback_for_prepared_status_rows(self) -> None:
        admin = self.example_user("iago")
        self.login_user(admin)
        now = timezone_now()
        deleted = now + timedelta(seconds=5)
        failed = now + timedelta(seconds=7)
        realm = admin.realm
        RealmExport.objects.bulk_create(
            [
                RealmExport(
                    id=9005,
                    realm=realm,
                    acting_user=admin,
                    date_requested=now,
                    status=RealmExport.SUCCEEDED,
                    export_path="synthetic.tar.gz",
                    type=RealmExport.EXPORT_FULL_WITH_CONSENT,
                ),
                RealmExport(
                    id=9001,
                    realm=realm,
                    acting_user=admin,
                    date_requested=now,
                    status=RealmExport.STARTED,
                ),
                RealmExport(
                    id=9004,
                    realm=realm,
                    acting_user=admin,
                    date_requested=now,
                    status=RealmExport.EXPORT_FROM_PRIOR_SERVER,
                ),
                RealmExport(
                    id=9002,
                    realm=realm,
                    acting_user=admin,
                    date_requested=now,
                    status=RealmExport.DELETED,
                    date_deleted=deleted,
                ),
                RealmExport(
                    id=9003,
                    realm=realm,
                    acting_user=admin,
                    date_requested=now,
                    status=RealmExport.FAILED,
                    date_failed=failed,
                ),
                RealmExport(
                    id=9006,
                    realm=realm,
                    acting_user=None,
                    date_requested=now,
                    status=RealmExport.SUCCEEDED,
                    export_path="cli.tar.gz",
                ),
            ]
        )
        url = "https://example.test/synthetic.tar.gz"
        with patch("zerver.lib.upload.get_export_tarball_url", return_value=url) as signed_url:
            with (
                patch.object(export, "_render_prepared_realm_export_rows", None),
                patch.object(export, "_render_projected_realm_export_rows", None),
            ):
                expected = export.get_realm_exports_serialized(realm)
            native = export._render_projected_realm_export_rows
            if callable(native):
                with (
                    patch.object(
                        export, "_render_projected_realm_export_rows", wraps=native
                    ) as render,
                    self.assert_database_query_count(1),
                ):
                    projected = export.get_realm_exports_serialized(realm)
                render.assert_called_once()
                self.assertEqual(orjson.dumps(projected), orjson.dumps(expected))
                self.assertEqual(signed_url.call_count, 2)
            result = self.assert_json_success(self.client_get("/json/export/realm"))["exports"]
            self.assertEqual(signed_url.call_count, 3 if callable(native) else 2)
            for args in signed_url.call_args_list:
                self.assertEqual(args.args, (realm, "synthetic.tar.gz"))
        self.assertEqual(result, expected)
        self.assertEqual([row["id"] for row in result], [9001, 9002, 9003, 9004, 9005])
        self.assertEqual([row["export_url"] for row in result], [None, None, None, None, url])
        self.assertEqual([row["pending"] for row in result], [True, False, False, False, False])
        self.assertEqual(result[1]["deleted_timestamp"], datetime_to_timestamp(deleted))
        self.assertEqual(result[2]["failed_timestamp"], datetime_to_timestamp(failed))
        self.assertTrue(result[3]["export_from_prior_server"])
        self.assertEqual(result[4]["export_type"], "full_with_consent")
        self.assertEqual(result[4]["export_time"], datetime_to_timestamp(now))
        self.assertEqual(result[4]["acting_user_id"], admin.id)

    def test_native_retains_order_and_last_duplicate(self) -> None:
        render = export._render_prepared_realm_export_rows
        if not callable(render):
            self.skipTest("requires the native export row renderer")
        rows = [
            (row_id, 1, 2, None, None, None, False, False, label)
            for row_id, label in ((9, "first"), (2, "second"), (9, "last"))
        ]
        output = render(rows)
        self.assertEqual([row["id"] for row in output], [2, 9])
        self.assertEqual(list(output[1]), list(export._REALM_EXPORT_ROW_KEYS))
        self.assertEqual(output[1]["export_type"], "last")
        self.assertIsNone(render([(2**100, *rows[0][1:])]))

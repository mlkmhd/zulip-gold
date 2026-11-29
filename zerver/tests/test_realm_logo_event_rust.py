from unittest.mock import patch

from zerver.lib import realm_logo
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Realm


class RealmLogoEventRustTest(ZulipTestCase):
    def test_payload_matches_reference_for_both_themes_and_plan_defaults(self) -> None:
        realm = self.example_user("hamlet").realm
        realm.logo_source = Realm.LOGO_UPLOADED
        realm.night_logo_source = Realm.LOGO_UPLOADED
        realm.logo_version = 8
        realm.night_logo_version = 11
        original_plan = realm.plan_type
        for night in (False, True):
            url_key = "night_logo_url" if night else "logo_url"
            source_key = "night_logo_source" if night else "logo_source"
            version = 11 if night else 8
            for limited in (False, True):
                with self.subTest(night=night, limited=limited):
                    realm.plan_type = Realm.PLAN_TYPE_LIMITED if limited else original_plan
                    with (
                        self.settings(DEFAULT_LOGO_URI="/static/configured.svg"),
                        patch.object(
                            realm_logo,
                            "get_uploaded_realm_logo_url",
                            return_value="/uploads/نمونه.svg",
                        ) as uploaded,
                    ):
                        with patch.object(realm_logo, "_build_prepared_realm_logo_event", None):
                            expected = realm_logo.get_realm_logo_data(realm, night)
                        actual = realm_logo.get_realm_logo_data(realm, night)
                    self.assertEqual(
                        actual.model_dump(exclude_unset=True),
                        expected.model_dump(exclude_unset=True),
                    )
                    self.assertEqual(
                        actual.model_dump(exclude_unset=True),
                        {
                            url_key: "/static/configured.svg" if limited else "/uploads/نمونه.svg",
                            source_key: Realm.LOGO_UPLOADED,
                        },
                    )
                    if limited:
                        uploaded.assert_not_called()
                    else:
                        self.assertEqual(uploaded.call_count, 2)
                        uploaded.assert_called_with(realm.id, version, night)

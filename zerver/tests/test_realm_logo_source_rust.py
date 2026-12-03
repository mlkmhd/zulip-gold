from itertools import product
from unittest import TestCase

from zerver.lib import realm_logo
from zerver.models import Realm


class RealmLogoSourceRustTest(TestCase):
    def test_selects_existing_source_for_both_variants_and_all_plan_types(self) -> None:
        for plan, day, night, is_night in product(
            Realm.ALL_PLAN_TYPES,
            (Realm.LOGO_DEFAULT, Realm.LOGO_UPLOADED),
            (Realm.LOGO_DEFAULT, Realm.LOGO_UPLOADED),
            (False, True),
        ):
            realm = Realm(plan_type=plan, logo_source=day, night_logo_source=night)
            expected = (
                Realm.LOGO_DEFAULT
                if plan == Realm.PLAN_TYPE_LIMITED
                else (night if is_night else day)
            )
            with self.subTest(plan=plan, day=day, night=night, is_night=is_night):
                self.assertEqual(realm_logo.get_realm_logo_source(realm, is_night), expected)
                if callable(realm_logo._select_realm_logo_source):
                    self.assertEqual(
                        realm_logo._select_realm_logo_source(
                            realm, is_night, Realm.PLAN_TYPE_LIMITED, Realm.LOGO_DEFAULT
                        ),
                        expected,
                    )

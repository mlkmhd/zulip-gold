from django.test import SimpleTestCase

from zerver.lib import native_group_payload
from zerver.lib.types import UserGroupMembersData, UserGroupMembersDict


class AnonymousGroupModelsRustTest(SimpleTestCase):
    def test_preserves_model_and_list_identity_with_original_key_order(self) -> None:
        direct_members = [5, 1, 5]
        direct_subgroups = [12, 2]
        selected: dict[int, UserGroupMembersDict] = {
            17: {"direct_members": direct_members, "direct_subgroups": direct_subgroups},
            3: {"direct_members": [], "direct_subgroups": []},
        }
        models = native_group_payload.materialize_anonymous_models(selected, UserGroupMembersData)
        if native_group_payload._anonymous_model_backend is None:
            self.assertIsNone(models)
            return
        assert models is not None
        self.assertEqual(list(models), [17, 3])
        self.assertEqual(models[17], UserGroupMembersData(direct_members, direct_subgroups))
        self.assertIs(models[17].direct_members, direct_members)
        self.assertIs(models[17].direct_subgroups, direct_subgroups)
        self.assertEqual(models[3], UserGroupMembersData([], []))
        self.assertEqual(
            native_group_payload.materialize_anonymous_models({}, UserGroupMembersData), {}
        )

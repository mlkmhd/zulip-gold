from typing import Literal
from unittest.mock import patch

from zerver.actions import realm_settings
from zerver.lib.test_classes import ZulipTestCase
from zerver.models.realms import RealmTopicsPolicyEnum


class LegacyRealmSettingEventRustTest(ZulipTestCase):
    def test_display_model_preserves_present_fields_and_python_reference(self) -> None:
        render = realm_settings._legacy_realm_setting_event_data
        setting_values: dict[
            Literal["allow_message_editing", "message_content_edit_limit_seconds", "topics_policy"],
            tuple[bool | int | str | None, ...],
        ] = {
            "allow_message_editing": (False, True),
            "message_content_edit_limit_seconds": (0, None, 42),
            "topics_policy": ("allow_empty_topic",),
        }
        for setting, values in setting_values.items():
            for value in values:
                with self.subTest(setting=setting, value=value):
                    with patch.object(
                        realm_settings, "_build_prepared_legacy_realm_setting_event", None
                    ):
                        expected = render(setting, value)
                    actual = render(setting, value)
                    self.assertEqual(
                        actual.model_dump(exclude_unset=True),
                        expected.model_dump(exclude_unset=True),
                    )
                    self.assertIn(setting, actual.model_fields_set)
                    self.assertEqual(
                        "mandatory_topics" in actual.model_fields_set, setting == "topics_policy"
                    )

    def test_topics_event_keeps_compatibility_flag_in_both_directions(self) -> None:
        admin = self.example_user("iago")
        realm = admin.realm
        realm_settings.do_set_realm_property(
            realm, "topics_policy", RealmTopicsPolicyEnum.allow_empty_topic, acting_user=admin
        )
        for policy in (
            RealmTopicsPolicyEnum.disable_empty_topic,
            RealmTopicsPolicyEnum.allow_empty_topic,
        ):
            with (
                self.subTest(policy=policy),
                self.capture_send_event_calls(expected_num_events=1) as events,
            ):
                realm_settings.do_set_realm_property(
                    realm, "topics_policy", policy, acting_user=admin
                )
            self.assertEqual(events[0]["event"]["property"], "default")
            self.assertEqual(events[0]["event"]["op"], "update_dict")
            self.assertEqual(
                events[0]["event"]["data"],
                {
                    "topics_policy": policy.name,
                    "mandatory_topics": policy is RealmTopicsPolicyEnum.disable_empty_topic,
                },
            )
            realm.refresh_from_db()
            self.assertEqual(realm.topics_policy, policy.value)

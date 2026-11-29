from unittest.mock import patch

from zerver.lib import native_settings_payload
from zerver.lib.events import apply_event
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import UserProfile


class SettingsEventReplayRustTest(ZulipTestCase):
    def apply_setting(self, state: dict[str, object], event: dict[str, object]) -> None:
        apply_event(
            self.example_user("hamlet"),
            state=state,
            event=event,
            client_gravatar=False,
            slim_presence=False,
            include_subscribers=False,
            linkifier_url_template=False,
            user_list_incomplete=False,
            include_deactivated_groups=False,
        )

    def test_selected_settings_and_timezone_keep_separate_maps(self) -> None:
        backend = native_settings_payload._replay_backend
        if backend is None:
            self.skipTest("Native settings replay is unavailable")
        for chosen in (None, backend):
            personal: dict[str, object] = {"enable_sounds": True, "timezone": "UTC"}
            default: dict[str, object] = {"enable_sounds": True}
            state: dict[str, object] = {
                "user_settings": personal,
                "realm_user_settings_defaults": default,
            }
            with patch.object(native_settings_payload, "_replay_backend", chosen):
                self.apply_setting(
                    state,
                    {
                        "type": "user_settings",
                        "property": "timezone",
                        "value": "Asia/Tehran",
                    },
                )
                self.apply_setting(
                    state,
                    {
                        "type": "user_settings",
                        "property": "enable_sounds",
                        "value": None,
                    },
                )
                self.apply_setting(
                    state,
                    {
                        "type": "realm_user_settings_defaults",
                        "op": "update",
                        "property": "enable_sounds",
                        "value": False,
                    },
                )
            self.assertIs(state["user_settings"], personal)
            self.assertIs(state["realm_user_settings_defaults"], default)
            self.assertEqual(personal, {"enable_sounds": None, "timezone": "Asia/Tehran"})
            self.assertEqual(default, {"enable_sounds": False})

    def test_unknown_personal_property_does_not_change_state(self) -> None:
        payload: dict[str, object] = {}
        state: dict[str, object] = {"user_settings": payload}
        event: dict[str, object] = {
            "type": "user_settings",
            "property": "unknown_setting",
            "value": True,
        }
        self.assertFalse(
            native_settings_payload.replay_settings_event(state, event, UserProfile.property_types)
        )
        with self.assertRaises(AssertionError):
            self.apply_setting(state, event)
        self.assertEqual(payload, {})

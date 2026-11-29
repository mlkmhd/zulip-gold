from collections.abc import Callable
from typing import TypeVar
from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.lib import native_settings_payload

T = TypeVar("T")


def producer(order: list[str], name: str, value: T) -> Callable[[], T]:
    def run() -> T:
        order.append(name)
        return value

    return run


class RegistrationSettingsRustTest(SimpleTestCase):
    def test_registration_keys_values_and_callback_order_match(self) -> None:
        backend = native_settings_payload._registration_backend
        if backend is None:
            self.skipTest("Native registration settings are unavailable")
        for personal in (False, True):
            expected = (
                ["emoji", "timezone", "sounds", "policy"]
                if personal
                else ["emoji", "sounds", "policy"]
            )
            orders: list[list[str]] = []
            payloads: list[dict[str, object]] = []
            selected: list[object] = ["نمونه"]
            for chosen in (None, backend):
                order: list[str] = []
                payload: dict[str, object] = {"existing": True}
                with patch.object(native_settings_payload, "_registration_backend", chosen):
                    native_settings_payload.append_registration_settings(
                        payload,
                        emoji_choices=producer(order, "emoji", selected),
                        timezone=producer(order, "timezone", "Asia/Tehran") if personal else None,
                        sounds=producer(order, "sounds", []),
                        read_policy=producer(order, "policy", "never"),
                    )
                orders.append(order)
                payloads.append(payload)
                self.assertIs(payload["emojiset_choices"], selected)
                self.assertEqual("timezone" in payload, personal)
            self.assertEqual(orders, [expected, expected])
            self.assertEqual(list(payloads[0].items()), list(payloads[1].items()))

    def test_failure_leaves_only_existing_and_completed_fields(self) -> None:
        payload: dict[str, object] = {"existing": True}

        def missing_sounds() -> object:
            raise ValueError("test producer error")

        def unreachable_policy() -> object:
            raise AssertionError("policy must only run after sounds")

        with self.assertRaisesRegex(ValueError, "test producer error"):
            native_settings_payload.append_registration_settings(
                payload,
                emoji_choices=list,
                timezone=lambda: "Asia/Tehran",
                sounds=missing_sounds,
                read_policy=unreachable_policy,
            )
        self.assertEqual(
            list(payload.items()),
            [("existing", True), ("emojiset_choices", []), ("timezone", "Asia/Tehran")],
        )

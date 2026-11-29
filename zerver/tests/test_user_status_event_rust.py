from itertools import product
from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.actions import user_status


class UserStatusEventRustTest(SimpleTestCase):
    def test_payload_matches_reference_for_set_clear_and_omitted_fields(self) -> None:
        if not callable(user_status._build_prepared_user_status_event):
            self.skipTest("Native user-status event contract is unavailable")

        for away, text, emoji in product(
            (None, False, True),
            (None, "", "آماده"),
            (
                (None, None, None),
                (None, "ignored", "ignored"),
                ("", "", "unicode_emoji"),
                ("car", "1f697", "unicode_emoji"),
                ("car", None, None),
            ),
        ):
            with self.subTest(away=away, text=text, emoji=emoji):
                with patch.object(user_status, "_build_prepared_user_status_event", None):
                    expected = user_status.build_user_status_event(47, away, text, *emoji)
                actual = user_status.build_user_status_event(47, away, text, *emoji)
                self.assertEqual(actual.model_fields_set, expected.model_fields_set)
                self.assertEqual(
                    list(actual.model_dump(exclude_unset=True).items()),
                    list(expected.model_dump(exclude_unset=True).items()),
                )

    def test_clear_keeps_explicit_false_blank_text_and_nullable_emoji_fields(self) -> None:
        event = user_status.build_user_status_event(47, False, "", "", None, None)
        self.assertEqual(
            event.model_dump(exclude_unset=True),
            {
                "user_id": 47,
                "away": False,
                "status_text": "",
                "emoji_name": "",
                "emoji_code": None,
                "reaction_type": None,
            },
        )

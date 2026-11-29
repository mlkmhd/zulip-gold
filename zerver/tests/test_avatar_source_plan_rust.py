from itertools import product
from unittest.mock import patch

from django.conf import settings
from typing_extensions import override

from zerver.lib import avatar
from zerver.lib.test_classes import ZulipTestCase


class AvatarSourcePlanRustTest(ZulipTestCase):
    def test_prepared_source_preserves_callback_selection_and_result(self) -> None:
        class AsStored(str):
            __slots__ = ()

            @override
            def __hash__(self) -> int:
                return hash("U")

            @override
            def __eq__(self, other: object) -> bool:
                return isinstance(other, str) and other == "U"

        with (
            patch.object(avatar, "get_avatar_url", return_value="stored") as stored,
            patch.object(avatar, "get_gravatar_url", return_value="server") as server,
            patch.object(avatar, "get_static_avatar_url", return_value="system") as system,
        ):
            for source, enabled, client in product(
                ("U", "J", "G", "", "تصویر", "\ud800", AsStored("custom")),
                (False, True),
                (False, True),
            ):
                with self.subTest(source=source, enabled=enabled, client=client):
                    with self.settings(ENABLE_GRAVATAR=enabled):
                        with patch.object(avatar, "_select_prepared_avatar_source", None):
                            expected = avatar.get_avatar_field(
                                10, 12, "user@example.test", source, 1, True, client
                            )
                        old_counts = (stored.call_count, server.call_count, system.call_count)
                        result = avatar.get_avatar_field(
                            10, 12, "user@example.test", source, 1, True, client
                        )
                        new_counts = (stored.call_count, server.call_count, system.call_count)
                    self.assertEqual(result, expected)
                    self.assertEqual(
                        tuple(b - a for a, b in zip(old_counts, new_counts, strict=True)),
                        (int(result == "stored"), int(result == "server"), 0),
                    )
            with patch.object(avatar, "_select_prepared_avatar_source", side_effect=AssertionError):
                self.assertEqual(
                    avatar.get_avatar_field(10, 12, settings.WELCOME_BOT, "U", 1, True, True),
                    "system",
                )
            system.assert_called_once_with(settings.WELCOME_BOT, True)

from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.uptimerobot import view


class UptimeRobotDisplayRustTest(TestCase):
    def test_prepared_transition_preserves_message(self) -> None:
        for arguments in (
            ("وب", "https://example.test", "recovered\nagain", "۴ دقیقه"),
            ("Web", "https://example.test", "", ""),
            ("Web", "https://example.test", "offline", None),
            ("surrogate\ud800", "host", "offline", None),
        ):
            with self.subTest(arguments=arguments):
                with patch.object(view, "_render_prepared_uptimerobot_transition", None):
                    reference = view._render_transition(*arguments)
                actual = view._render_transition(*arguments)
                self.assertEqual(actual, reference)
                self.assertEqual("\nIt was down for " in actual, arguments[-1] is not None)

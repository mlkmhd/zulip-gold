from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.pingdom import view


class PingdomDisplayRustTest(TestCase):
    def test_prepared_transition_preserves_text_with_or_without_details(self) -> None:
        for arguments in (
            ("مثال.test", "HTTP", "UP", "DOWN", "خط اول\nخط دوم"),
            ("mail.test", "SMTP", "DOWN", "UP", None),
            ("other.test", "IMAP", "UP", "DOWN", ""),
            ("name\ud800", "PING", "DOWN", "UP", None),
        ):
            with self.subTest(arguments=arguments):
                with patch.object(view, "_render_prepared_pingdom_status", None):
                    reference = view._render_status(*arguments)
                actual = view._render_status(*arguments)
                self.assertEqual(actual, reference)
                self.assertTrue(actual.endswith("." if arguments[-1] is None else "```"))

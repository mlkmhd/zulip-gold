from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.buildbot import view


class BuildbotDisplayRustTest(TestCase):
    def test_prepared_build_notice_preserves_result_and_number(self) -> None:
        for arguments in (
            (10**120, "بیلد", "https://example.test", "success"),
            (True, "build", "https://example.test", None),
            (-1, "", "", "unknown"),
            (1, "surrogate\ud800", "", "cancelled"),
        ):
            with self.subTest(arguments=arguments):
                with patch.object(view, "_render_prepared_buildbot", None):
                    reference = view._render_build(*arguments)
                actual = view._render_build(*arguments)
                self.assertEqual(actual, reference)
                self.assertEqual("(result:" in actual, arguments[-1] is not None)

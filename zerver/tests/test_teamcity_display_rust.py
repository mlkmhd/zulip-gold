from unittest import TestCase
from unittest.mock import patch

from zerver.lib.exceptions import UnsupportedWebhookEventTypeError
from zerver.webhooks.teamcity import view


class TeamCityDisplayRustTest(TestCase):
    def test_prepared_build_notice_preserves_status_and_links(self) -> None:
        for result, delta, status in (
            ("success", "fixed", ""),
            ("success", "", ""),
            ("failure", "broken", "خطا\n۲"),
            ("failure", "other", ""),
            ("running", "", ""),
            ("failure", "", "surrogate\ud800"),
        ):
            with self.subTest(result=result, delta=delta):
                args = ("بیلد", "https://example.test", "custom", "01", result, delta, status)
                with patch.object(view, "_render_prepared_teamcity", None):
                    reference = view._render_build(*args)
                self.assertEqual(view._render_build(*args), reference)
        with self.assertRaises(UnsupportedWebhookEventTypeError):
            view._render_build("build", "", "", "", "other", "", "")

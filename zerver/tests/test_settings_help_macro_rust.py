from unittest import TestCase
from unittest.mock import patch

from zerver.lib.markdown import help_settings_links as app


class SettingsHelpMacroRustTest(TestCase):
    def test_two_markers_and_affixes_match_original(self) -> None:
        rows = [
            "before {settings_tab|profile} between {settings_tab|topics} after",
            "untouched",
        ]
        renderer = app.Setting()
        with patch.object(app, "_expand_prepared_settings_help_macros", None):
            expected = renderer.run(rows)
        self.assertEqual(renderer.run(rows), expected)
        self.assertIn("before ", expected)
        self.assertIn(" after", expected)

    def test_unknown_setting_stops_before_later_macros(self) -> None:
        with self.assertRaisesRegex(KeyError, "unknown"):
            app.Setting().run(["{settings_tab|unknown}", "{settings_tab|profile}"])

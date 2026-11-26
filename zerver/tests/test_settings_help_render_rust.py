from unittest import TestCase
from unittest.mock import patch

from markdown import Markdown

from zerver.lib.markdown import help_settings_links as app


class SettingsHelpRenderRustTest(TestCase):
    def test_all_settings_and_both_presentation_modes(self) -> None:
        for relative in (False, True):
            with patch.object(app, "relative_settings_links", relative):
                for name, opts in app.link_mapping.items():
                    with self.subTest(name=name, relative=relative):
                        with patch.object(app, "_render_prepared_settings_help_link", None):
                            reference = app.getMarkdown(*opts)
                        self.assertEqual(app.getMarkdown(*opts), reference)

    def test_registered_help_renderer_uses_the_same_link(self) -> None:
        with patch.object(app, "relative_settings_links", True):
            rendered = Markdown(extensions=[app.makeExtension()]).convert("{settings_tab|topics}")
        self.assertIn('href="/#settings/topics"', rendered)

from unittest import TestCase
from unittest.mock import Mock, patch

from typing_extensions import override

from zerver.lib.webhooks import git


class GitReleaseNoticeRustTest(TestCase):
    def test_exact_release_text_preserves_unicode_and_literals(self) -> None:
        self.assertEqual(
            git.get_release_event_message(
                " کاربر\ud800 ", "pre-released", "{tag}\n", "[نام] 🌱", "https://example.test/a_(b)"
            ),
            " کاربر\ud800  pre-released release [[نام] 🌱](https://example.test/a_(b)) for tag {tag}\n.",
        )
        self.assertEqual(
            git.get_release_event_message("A", "published", "", "", ""),
            "A published release []() for tag .",
        )

    def test_default_template_uses_native_output_when_present(self) -> None:
        native = Mock(return_value="rendered")
        with patch.object(git, "_rust_render_prepared_git_release_notice", native):
            self.assertEqual(git.get_release_event_message("A", "B", "C", "D", "E"), "rendered")
        native.assert_called_once_with("A", "B", "C", "D", "E")

    def test_custom_template_and_string_subclass_preserve_formatting(self) -> None:
        native = Mock(side_effect=AssertionError("non-default template must use Python"))
        with (
            patch.object(git, "_rust_render_prepared_git_release_notice", native),
            patch.object(git, "RELEASE_MESSAGE_TEMPLATE", "{tagname} / {release_name}"),
        ):
            self.assertEqual(git.get_release_event_message("A", "B", "C", "D", "E"), "C / D")
        native.assert_not_called()

        class ReleaseName(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            git.get_release_event_message("A", "published", "v2", ReleaseName("D"), ""),
            "A published release [custom]() for tag v2.",
        )

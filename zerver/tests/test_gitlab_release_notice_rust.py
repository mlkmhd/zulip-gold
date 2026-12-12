from unittest import TestCase
from unittest.mock import Mock, patch

from typing_extensions import override

from zerver.lib.webhooks import git


class GitLabReleaseNoticeRustTest(TestCase):
    def test_plain_and_linked_notices_preserve_exact_format(self) -> None:
        plain = git.RELEASE_MESSAGE_TEMPLATE_WITHOUT_USER_NAME_WITHOUT_URL
        linked = git.RELEASE_MESSAGE_TEMPLATE_WITHOUT_USER_NAME
        self.assertEqual(
            git.render_gitlab_release_notice("deleted", "{tag}\n", " نام\ud800 🌱 ", plain),
            "Release  نام\ud800 🌱  for tag {tag}\n was deleted.",
        )
        self.assertEqual(
            git.render_gitlab_release_notice("updated", "v2", "[]", linked, url=""),
            "Release [[]]() for tag v2 was updated.",
        )

    def test_default_template_uses_native_output(self) -> None:
        native = Mock(return_value="rendered")
        with patch.object(git, "_rust_render_prepared_gitlab_release_notice", native):
            self.assertEqual(
                git.render_gitlab_release_notice(
                    "created",
                    "v2",
                    "name",
                    git.RELEASE_MESSAGE_TEMPLATE_WITHOUT_USER_NAME,
                    url="url",
                ),
                "rendered",
            )
        native.assert_called_once_with("created", "v2", "name", "url")

    def test_custom_template_and_string_subclass_preserve_formatting(self) -> None:
        native = Mock(side_effect=AssertionError("non-default template must use Python"))
        with patch.object(git, "_rust_render_prepared_gitlab_release_notice", native):
            self.assertEqual(
                git.render_gitlab_release_notice("deleted", "v2", "name", "{tagname}: {action}"),
                "v2: deleted",
            )
        native.assert_not_called()

        class ReleaseName(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            git.render_gitlab_release_notice(
                "deleted",
                "v2",
                ReleaseName("name"),
                git.RELEASE_MESSAGE_TEMPLATE_WITHOUT_USER_NAME_WITHOUT_URL,
            ),
            "Release custom for tag v2 was deleted.",
        )

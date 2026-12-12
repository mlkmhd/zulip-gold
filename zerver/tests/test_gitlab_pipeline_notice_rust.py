from unittest import TestCase
from unittest.mock import Mock, patch

from typing_extensions import override

from zerver.webhooks.gitlab import view


class GitLabPipelineNoticeRustTest(TestCase):
    def test_build_row_keeps_artifact_links_and_unicode(self) -> None:
        self.assertEqual(
            view._format_pipeline_build("نام\ud800", "u_(x)", "ok", "{file} 🌱"),
            "* [نام\ud800](u_(x)) - ok\n"
            "  * built artifact: *{file} 🌱* [[Browse](u_(x)/artifacts/browse)|[Download](u_(x)/artifacts/download)]\n",
        )
        self.assertEqual(view._format_pipeline_build("A", "B", "C", None), "* [A](B) - C\n")

    def test_final_pipeline_removes_exactly_one_trailing_linefeed(self) -> None:
        self.assertEqual(
            view._finish_pipeline_text(8, "u", "started", " first\n\n"),
            "[Pipeline (8)](u) started with build(s):\n first\n.",
        )
        self.assertEqual(
            view._finish_pipeline_text(8, "u", "started", ""),
            "[Pipeline (8)](u) started with build(s):\n.",
        )

    def test_pipeline_rust_dispatch_and_string_subclass_fallback(self) -> None:
        native = Mock(return_value="native")
        with patch.object(view, "_rust_finish_gitlab_pipeline", native):
            self.assertEqual(view._finish_pipeline_text(7, "u", "started", ""), "native")
        native.assert_called_once_with("7", "u", "started", "")

        class BuildName(str):
            __slots__ = ()

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        self.assertEqual(
            view._format_pipeline_build(BuildName("A"), "B", "C", None),
            "* [custom](B) - C\n",
        )

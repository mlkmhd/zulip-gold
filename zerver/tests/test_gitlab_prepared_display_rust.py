from unittest import TestCase
from unittest.mock import patch

from typing_extensions import override

from zerver.webhooks.gitlab import view


class GitLabPreparedDisplayRustTest(TestCase):
    def test_feature_flag_keeps_supplied_text_and_punctuation(self) -> None:
        self.assertEqual(
            view._format_feature_flag_notice("نام\ud800", "deactivated", "{旗}", "u_(x)"),
            "نام\ud800 deactivated the feature flag [{旗}](u_(x)).",
        )

    def test_emoji_keeps_empty_or_prepared_suffix(self) -> None:
        self.assertEqual(view._format_emoji_notice("A", "added", "x", ""), "A added the emoji :x:.")
        self.assertEqual(
            view._format_emoji_notice("A", "removed", "雪", " from [a comment](u)"),
            "A removed the emoji :雪: from [a comment](u).",
        )

    def test_custom_template_and_string_subclass_are_unchanged(self) -> None:
        class Name(str):
            __slots__ = ()

            @override
            def __format__(self, _spec: str) -> str:
                return "Custom"

        self.assertEqual(
            view._format_feature_flag_notice("A", "activated", Name("ignored"), "u"),
            "A activated the feature flag [Custom](u).",
        )
        with patch.object(view, "EMOJI_MESSAGE_TEMPLATE", "{emoji_text} by {user_name}"):
            self.assertEqual(view._format_emoji_notice("A", "added", "x", ""), "x by A")

    def test_design_comment_preserves_reference_and_prepared_quote(self) -> None:
        fields = dict(
            user_name="A\ud800",
            action="[commented](n)",
            design_name="雪",
            design_url="d",
            content_message="\n~~~ quote\n```\n~~~",
        )
        self.assertEqual(
            view._format_design_comment_notice(include_title=True, **fields),
            "A\ud800 [commented](n) on design [雪](d):\n\n~~~ quote\n```\n~~~",
        )
        self.assertEqual(
            view._format_design_comment_notice(include_title=False, **fields),
            "A\ud800 [commented](n):\n\n~~~ quote\n```\n~~~",
        )

    def test_design_comment_preserves_custom_templates(self) -> None:
        with patch.object(
            view, "DESIGN_COMMENT_MESSAGE_TEMPLATE_WITHOUT_REFERENCE", "{design_name}: {action}"
        ):
            self.assertEqual(
                view._format_design_comment_notice(
                    user_name="A",
                    include_title=False,
                    action="commented",
                    design_name="雪",
                    design_url="d",
                    content_message="",
                ),
                "雪: commented",
            )

    def test_deployment_status_preserves_plain_name_and_running_commit(self) -> None:
        self.assertEqual(
            view._format_deployment_status("blocked", "deployment", "A", "s", "u", "title"),
            "The deployment is blocked and awaiting manual action.",
        )
        self.assertEqual(
            view._format_deployment_status("running", "deployment", "A", "s", "u", "雪\ud800"),
            "A started a new deployment:\n> [s](u) 雪\ud800",
        )

    def test_deployment_decision_preserves_prepared_quote(self) -> None:
        self.assertEqual(
            view._format_deployment_decision("@_**A|1**", "rejected", "deployment", "\nquote"),
            "@_**A|1** rejected the deployment.\nquote",
        )
        self.assertEqual(
            view._format_deployment_decision("A", "approved", "[deployment](u)", ""),
            "A approved the [deployment](u).",
        )

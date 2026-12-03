from unittest import TestCase
from unittest.mock import patch

from zerver.webhooks.semaphore import view


class SemaphoreDisplayRustTest(TestCase):
    def test_prepared_notices_preserve_content(self) -> None:
        args: dict[str, str | int] = dict.fromkeys(
            [
                "build_url",
                "status",
                "commit_hash",
                "commit_message",
                "commit_url",
                "email",
                "deploy_url",
                "server_name",
                "pipeline_name",
                "workflow_url",
                "pipeline_result",
                "branch_name",
                "author_name",
                "author_url",
                "pull_request_title",
                "pull_request_url",
                "tag_name",
                "tag_url",
                "event_name",
            ],
            "متن\nمثال",
        )
        args.update(build_number=10**100, deploy_number=-1, pull_request_number=True)
        for kind, template in (
            ("build", view.BUILD_TEMPLATE),
            ("deploy", view.DEPLOY_TEMPLATE),
            ("gh_push", view.GH_PUSH_TEMPLATE),
            ("push", view.PUSH_TEMPLATE),
            ("gh_pull_request", view.GH_PULL_REQUEST_TEMPLATE),
            ("pull_request", view.PULL_REQUEST_TEMPLATE),
            ("gh_tag", view.GH_TAG_TEMPLATE),
            ("tag", view.TAG_TEMPLATE),
            ("default", view.DEFAULT_TEMPLATE),
        ):
            with self.subTest(kind=kind):
                with patch.object(view, "_render_prepared_semaphore", None):
                    reference = view._render_notice(kind, template, **args)
                self.assertEqual(view._render_notice(kind, template, **args), reference)
        args["email"] = "surrogate\ud800"
        self.assertEqual(
            view._render_notice("build", view.BUILD_TEMPLATE, **args),
            view.BUILD_TEMPLATE.format(**args),
        )

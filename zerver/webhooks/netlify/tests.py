from django.test import SimpleTestCase

from zerver.lib.test_classes import WebhookTestCase
from zerver.webhooks.netlify.view import render_deploy_notice


class NetlifyDeployDisplayTest(SimpleTestCase):
    def test_lock_notices_preserve_chars_and_spacing(self) -> None:
        for event, verb in (("deploy_locked", "locked"), ("deploy_unlocked", "unlocked")):
            with self.subTest(event=event):
                self.assertEqual(
                    render_deploy_notice(
                        event,
                        "The build [{build_name}]({build_url}) on branch {branch_name} "
                        f"is now {verb}.",
                        build_name=" گزارش {v} ",
                        build_url="https://example.test/a?x=1&y=2",
                        branch_name="رفع 🧪\ud800",
                        state="not used for lock notices",
                    ),
                    f"The build [ گزارش {{v}} ](https://example.test/a?x=1&y=2) "
                    f"on branch رفع 🧪\ud800 is now {verb}.",
                )

    def test_dynamic_status_keeps_python_formatting(self) -> None:
        self.assertEqual(
            render_deploy_notice(
                "deploy_building",
                "The build [{build_name}]({build_url}) on branch {branch_name} is now {{ready}}.",
                build_name="demo",
                build_url="https://example.test",
                branch_name="main",
                state="{{ready}}",
            ),
            "The build [demo](https://example.test) on branch main is now {ready}.",
        )


class NetlifyHookTests(WebhookTestCase):
    def test_building_message(self) -> None:
        expected_topic_name = "master"
        expected_message = "The build [objective-jepsen-35fbb2](http://objective-jepsen-35fbb2.netlify.com) on branch master is now building."

        self.check_webhook("deploy_building", expected_topic_name, expected_message)

    def test_created_message(self) -> None:
        expected_topic_name = "master"
        expected_message = "The build [objective-jepsen-35fbb2](http://objective-jepsen-35fbb2.netlify.com) on branch master is now ready."

        self.check_webhook("deploy_created", expected_topic_name, expected_message)

    def test_failed_message(self) -> None:
        expected_topic_name = "master"
        expected_message = (
            "The build [objective-jepsen-35fbb2](http://objective-jepsen-35fbb2.netlify.com) "
            "on branch master failed during stage 'building site': Build script returned non-zero exit code: 127"
        )

        self.check_webhook("deploy_failed", expected_topic_name, expected_message)

    def test_locked_message(self) -> None:
        expected_topic_name = "master"
        expected_message = (
            "The build [objective-jepsen-35fbb2](http://objective-jepsen-35fbb2.netlify.com) "
            "on branch master is now locked."
        )

        self.check_webhook("deploy_locked", expected_topic_name, expected_message)

    def test_unlocked_message(self) -> None:
        expected_topic_name = "master"
        expected_message = (
            "The build [objective-jepsen-35fbb2](http://objective-jepsen-35fbb2.netlify.com) "
            "on branch master is now unlocked."
        )

        self.check_webhook("deploy_unlocked", expected_topic_name, expected_message)

from dataclasses import asdict
from datetime import timedelta
from unittest.mock import patch

import time_machine
from django.conf import settings
from django.utils.timezone import now as timezone_now
from typing_extensions import override

from zerver.actions.create_user import do_create_user
from zerver.actions.onboarding_steps import do_mark_onboarding_step_as_read
from zerver.lib import onboarding_steps as onboarding_steps_module
from zerver.lib.event_types import OnboardingStepsEvent
from zerver.lib.onboarding_steps import (
    ALL_ONBOARDING_STEPS,
    APIOnboardingStep,
    get_next_onboarding_steps,
    render_native_onboarding_step_rows,
)
from zerver.lib.test_classes import ZulipTestCase
from zerver.models import OnboardingStep, ScheduledMessage
from zerver.models.realms import get_realm
from zerver.models.users import get_system_bot


# Splitting this out, since I imagine this will eventually have most of the
# complicated onboarding steps logic.
class TestGetNextOnboardingSteps(ZulipTestCase):
    @override
    def setUp(self) -> None:
        super().setUp()
        self.user = do_create_user(
            "user@zulip.com", "password", get_realm("zulip"), "user", acting_user=None
        )

    def test_native_selection_keeps_order_and_configuration(self) -> None:
        native = onboarding_steps_module._rust_select_unseen_onboarding_steps
        if native is None:
            self.skipTest("Rust onboarding step selector is not available")
        do_mark_onboarding_step_as_read(self.user, "intro_inbox_view_modal")
        for show_video in (None, "https://video.example.test/intro"):
            with self.settings(NAVIGATION_TOUR_VIDEO_URL=show_video):
                with patch.object(
                    onboarding_steps_module, "_rust_select_unseen_onboarding_steps", None
                ):
                    expected = get_next_onboarding_steps(self.user)
                with patch.object(
                    onboarding_steps_module, "_rust_select_unseen_onboarding_steps", wraps=native
                ) as select:
                    self.assertEqual(get_next_onboarding_steps(self.user), expected)
                    select.assert_called_once()

        names = ["", "ظاهر", "😀", "\\ud800", "ظاهر", "VIEW"]
        for seen in ([], ["ظاهر"], ["", "\\ud800"], ["view"], names):
            self.assertEqual(native(names, seen), [i for i, n in enumerate(names) if n not in seen])
        self.assertIsNone(native(names, [None]))

    def test_native_rows_match_next_steps_and_exact_text(self) -> None:
        if onboarding_steps_module._render_prepared_onboarding_step_rows is None:
            self.skipTest("Rust onboarding step renderer is not available")
        do_mark_onboarding_step_as_read(self.user, "intro_inbox_view_modal")
        steps = get_next_onboarding_steps(self.user)
        self.assertEqual(
            render_native_onboarding_step_rows(steps), [asdict(step) for step in steps]
        )
        self.assertEqual(render_native_onboarding_step_rows([]), [])
        unusual = [
            APIOnboardingStep(type="one_time_notice", name="راهنما 🧭"),
            APIOnboardingStep(type="one_time_action", name=""),
            APIOnboardingStep(type="one_time_action", name=chr(0xD800)),
        ]
        self.assertEqual(
            render_native_onboarding_step_rows(unusual), [asdict(step) for step in unusual]
        )

        class StepName(str):
            __slots__ = ()

        self.assertIsNone(
            render_native_onboarding_step_rows(
                [APIOnboardingStep(type="one_time_notice", name=StepName("custom"))]
            )
        )

    def test_initial_rows_preserve_seen_steps_and_tutorial_settings(self) -> None:
        do_mark_onboarding_step_as_read(self.user, "intro_inbox_view_modal")
        native = onboarding_steps_module._render_unseen_onboarding_step_rows
        for enabled, video in (
            (True, None),
            (True, "https://video.example.test/intro"),
            (False, None),
        ):
            with self.settings(TUTORIAL_ENABLED=enabled, NAVIGATION_TOUR_VIDEO_URL=video):
                expected = [asdict(step) for step in get_next_onboarding_steps(self.user)]
                with (
                    patch.object(
                        onboarding_steps_module,
                        "_render_unseen_onboarding_step_rows",
                        side_effect=native or (lambda *args: None),
                    ) as witness,
                    self.assert_database_query_count(int(enabled)),
                ):
                    self.assertEqual(
                        onboarding_steps_module.get_next_onboarding_step_rows(self.user), expected
                    )
                self.assertEqual(witness.call_count, int(enabled))

    def test_some_done_some_not(self) -> None:
        # "visibility_policy_banner" is already marked as read for a new user.
        onboarding_step = OnboardingStep.objects.get(user=self.user)
        self.assertEqual(onboarding_step.onboarding_step, "visibility_policy_banner")

        do_mark_onboarding_step_as_read(self.user, "intro_inbox_view_modal")
        onboarding_steps = get_next_onboarding_steps(self.user)
        self.assert_length(onboarding_steps, 9)
        self.assertEqual(onboarding_steps[0].name, "intro_recent_view_modal")
        self.assertEqual(onboarding_steps[1].name, "first_stream_created_banner")
        self.assertEqual(onboarding_steps[2].name, "jump_to_conversation_banner")
        self.assertEqual(onboarding_steps[3].name, "non_interleaved_view_messages_fading")
        self.assertEqual(onboarding_steps[4].name, "interleaved_view_messages_fading")
        self.assertEqual(onboarding_steps[5].name, "intro_resolve_topic")
        self.assertEqual(onboarding_steps[6].name, "navigation_tour_video")
        self.assertEqual(onboarding_steps[7].name, "intro_go_to_conversation_tooltip")
        self.assertEqual(onboarding_steps[8].name, "narrow_to_dm_with_welcome_bot_new_user")

        with self.settings(TUTORIAL_ENABLED=False):
            onboarding_steps = get_next_onboarding_steps(self.user)
        self.assert_length(onboarding_steps, 0)

        with self.settings(NAVIGATION_TOUR_VIDEO_URL=None):
            onboarding_steps = get_next_onboarding_steps(self.user)
        self.assertTrue(all(step.name != "navigation_tour_video" for step in onboarding_steps))

    def test_all_onboarding_steps_done(self) -> None:
        self.assertNotEqual(get_next_onboarding_steps(self.user), [])

        for onboarding_step in ALL_ONBOARDING_STEPS:  # nocoverage
            do_mark_onboarding_step_as_read(self.user, onboarding_step.name)

        self.assertEqual(get_next_onboarding_steps(self.user), [])


class TestOnboardingSteps(ZulipTestCase):
    @override
    def setUp(self) -> None:
        super().setUp()
        OnboardingStep.objects.filter(user=self.example_user("hamlet")).delete()

    def test_do_mark_onboarding_step_as_read(self) -> None:
        user = self.example_user("hamlet")
        do_mark_onboarding_step_as_read(user, "intro_inbox_view_modal")
        self.assertEqual(
            list(
                OnboardingStep.objects.filter(user=user).values_list("onboarding_step", flat=True)
            ),
            ["intro_inbox_view_modal"],
        )

    def test_mark_step_uses_existing_rendered_rows_and_keeps_event_contract(self) -> None:
        user = self.example_user("hamlet")
        seen = "intro_inbox_view_modal"
        native = onboarding_steps_module._render_unseen_onboarding_step_rows
        for enabled, video_url in (
            (True, None),
            (True, "https://video.example.test/intro"),
            (False, None),
        ):
            with (
                self.subTest(enabled=enabled, video_url=video_url),
                self.settings(TUTORIAL_ENABLED=enabled, NAVIGATION_TOUR_VIDEO_URL=video_url),
                patch.object(
                    onboarding_steps_module,
                    "_render_unseen_onboarding_step_rows",
                    side_effect=native or (lambda *args: None),
                ) as render,
                patch("zerver.actions.onboarding_steps.send_event_on_commit") as send,
            ):
                do_mark_onboarding_step_as_read(user, seen)
                expected = [asdict(step) for step in get_next_onboarding_steps(user)]
                send.assert_called_once()
                realm, event, audience = send.call_args.args
                self.assertEqual(realm.id, user.realm_id)
                self.assertEqual(audience, [user.id])
                self.assertIsInstance(event, OnboardingStepsEvent)
                self.assertEqual(event.type, "onboarding_steps")
                self.assertEqual([step.model_dump() for step in event.onboarding_steps], expected)
                self.assertNotIn(seen, [step.name for step in event.onboarding_steps])
                self.assertEqual(render.call_count, int(enabled))

        self.assertEqual(OnboardingStep.objects.filter(user=user, onboarding_step=seen).count(), 1)

    def test_onboarding_steps_url_endpoint(self) -> None:
        user = self.example_user("hamlet")
        self.login_user(user)
        result = self.client_post(
            "/json/users/me/onboarding_steps", {"onboarding_step": "intro_recent_view_modal"}
        )
        self.assert_json_success(result)
        self.assertEqual(
            list(
                OnboardingStep.objects.filter(user=user).values_list("onboarding_step", flat=True)
            ),
            ["intro_recent_view_modal"],
        )

        result = self.client_post("/json/users/me/onboarding_steps", {"onboarding_step": "invalid"})
        self.assert_json_error(result, "Unknown onboarding_step: invalid")
        self.assertEqual(
            list(
                OnboardingStep.objects.filter(user=user).values_list("onboarding_step", flat=True)
            ),
            ["intro_recent_view_modal"],
        )

    def test_schedule_navigation_tour_video_reminder(self) -> None:
        user = self.example_user("hamlet")
        self.login_user(user)

        now = timezone_now()
        with time_machine.travel(now, tick=False):
            result = self.client_post(
                "/json/users/me/onboarding_steps",
                {
                    "onboarding_step": "navigation_tour_video",
                    "schedule_navigation_tour_video_reminder_delay": 30,
                },
            )
        self.assert_json_success(result)
        self.assertEqual(
            list(
                OnboardingStep.objects.filter(user=user).values_list("onboarding_step", flat=True)
            ),
            ["navigation_tour_video"],
        )
        scheduled_message = ScheduledMessage.objects.last()
        assert scheduled_message is not None
        expected_scheduled_timestamp = now + timedelta(seconds=30)
        self.assertEqual(scheduled_message.scheduled_timestamp, expected_scheduled_timestamp)
        self.assertEqual(
            scheduled_message.sender.id, get_system_bot(settings.WELCOME_BOT, user.realm_id).id
        )
        self.assertIn("Welcome to Zulip video", scheduled_message.content)

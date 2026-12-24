# See https://zulip.readthedocs.io/en/latest/subsystems/onboarding-steps.html
# for documentation on this subsystem.
from collections.abc import Callable
from dataclasses import asdict, dataclass
from os import environ
from typing import TypedDict, cast

from django.conf import settings
from django.db import connections, router, transaction
from django.db.backends.utils import CursorWrapper
from django.db.models.signals import post_init, pre_init

from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.models import OnboardingStep, UserProfile


@dataclass
class APIOnboardingStep:
    type: str
    name: str


@dataclass
class OneTimeNotice:
    name: str

    def to_dict(self) -> APIOnboardingStep:
        return APIOnboardingStep(
            type="one_time_notice",
            name=self.name,
        )


@dataclass
class OneTimeAction:
    name: str

    def to_dict(self) -> APIOnboardingStep:
        return APIOnboardingStep(
            type="one_time_action",
            name=self.name,
        )


ONE_TIME_NOTICES: list[OneTimeNotice] = [
    OneTimeNotice(
        name="visibility_policy_banner",
    ),
    OneTimeNotice(
        name="intro_inbox_view_modal",
    ),
    OneTimeNotice(
        name="intro_recent_view_modal",
    ),
    OneTimeNotice(
        name="first_stream_created_banner",
    ),
    OneTimeNotice(
        name="jump_to_conversation_banner",
    ),
    OneTimeNotice(
        name="non_interleaved_view_messages_fading",
    ),
    OneTimeNotice(
        name="interleaved_view_messages_fading",
    ),
    OneTimeNotice(
        name="intro_resolve_topic",
    ),
    OneTimeNotice(
        name="navigation_tour_video",
    ),
    OneTimeNotice(
        name="intro_go_to_conversation_tooltip",
    ),
]

ONE_TIME_ACTIONS = [OneTimeAction(name="narrow_to_dm_with_welcome_bot_new_user")]

ALL_ONBOARDING_STEPS: list[OneTimeNotice | OneTimeAction] = ONE_TIME_NOTICES + ONE_TIME_ACTIONS


_onboarding_backend = load_native_contract("ZULIP_RUST_ONBOARDING_TEXT", "ONBOARDING_TEXT_API")
_rust_select_unseen_onboarding_steps = getattr(
    _onboarding_backend,
    "select_unseen_onboarding_steps",
    None,
)
_render_prepared_onboarding_step_rows = getattr(
    _onboarding_backend, "render_prepared_onboarding_step_rows", None
)


_render_unseen_onboarding_step_rows = getattr(
    _onboarding_backend, "render_unseen_onboarding_step_rows", None
)


class OnboardingStepRow(TypedDict):
    type: str
    name: str


def render_native_onboarding_step_rows(
    steps: list[APIOnboardingStep],
) -> list[OnboardingStepRow] | None:
    if _render_prepared_onboarding_step_rows is None:
        return None
    return cast(
        "list[OnboardingStepRow] | None",
        _render_prepared_onboarding_step_rows(steps, APIOnboardingStep),
    )


_NOTICE_TO_DICT = OneTimeNotice.to_dict
_ACTION_TO_DICT = OneTimeAction.to_dict


def _seen_onboarding_steps(user: UserProfile) -> list[str]:
    seen_onboarding_steps: list[str] = list(
        OnboardingStep.objects.filter(user=user).values_list("onboarding_step", flat=True)
    )
    if settings.NAVIGATION_TOUR_VIDEO_URL is None:
        # Server admin disabled navigation tour video, treat it as seen.
        seen_onboarding_steps.append("navigation_tour_video")

    return seen_onboarding_steps


def _can_render_onboarding_steps_natively() -> bool:
    return (
        OneTimeNotice.to_dict is _NOTICE_TO_DICT
        and OneTimeAction.to_dict is _ACTION_TO_DICT
        and type(ALL_ONBOARDING_STEPS) is list
        and all(
            type(step) in (OneTimeNotice, OneTimeAction) and "to_dict" not in vars(step)
            for step in ALL_ONBOARDING_STEPS
        )
    )


def get_next_onboarding_steps(user: UserProfile) -> list[APIOnboardingStep]:
    if not settings.TUTORIAL_ENABLED:
        return []

    return _get_next_onboarding_steps(_seen_onboarding_steps(user))


def _get_next_onboarding_steps(seen_onboarding_steps: list[str]) -> list[APIOnboardingStep]:
    if callable(_rust_select_unseen_onboarding_steps) and _can_render_onboarding_steps_natively():
        selected = _rust_select_unseen_onboarding_steps(
            [step.name for step in ALL_ONBOARDING_STEPS], seen_onboarding_steps
        )
        if selected is not None:
            return [ALL_ONBOARDING_STEPS[index].to_dict() for index in selected]

    seen_onboarding_steps_set = frozenset(seen_onboarding_steps)

    onboarding_steps: list[APIOnboardingStep] = []
    for onboarding_step in ALL_ONBOARDING_STEPS:
        if onboarding_step.name in seen_onboarding_steps_set:
            continue
        onboarding_steps.append(onboarding_step.to_dict())

    return onboarding_steps


def get_next_onboarding_step_rows(user: UserProfile) -> list[OnboardingStepRow]:
    if not settings.TUTORIAL_ENABLED:
        return []

    seen = _seen_onboarding_steps(user)
    native = _render_unseen_onboarding_step_rows
    if native is not None and _can_render_onboarding_steps_natively():
        rows = cast(
            "list[OnboardingStepRow] | None",
            native(ALL_ONBOARDING_STEPS, seen, OneTimeNotice, OneTimeAction),
        )
        if rows is not None:
            return rows

    steps = _get_next_onboarding_steps(seen)
    rendered = render_native_onboarding_step_rows(steps)
    if rendered is not None:
        return rendered
    return [cast(OnboardingStepRow, asdict(step)) for step in steps]


_copy_flag = "ZULIP_RUST_SIGNUP_ONBOARDING_COPY"
_copy_contract = "SIGNUP_ONBOARDING_COPY_API"
_copy_backend = (
    load_native_contract(_copy_flag, _copy_contract) if environ.get(_copy_flag) == "1" else None
)
_copy_native: Callable[[CursorWrapper, int, int], None] | None = (
    getattr(_copy_backend, "copy_signup_onboarding_steps", None)
    if getattr(_copy_backend, _copy_contract, None) == 1
    else None
)


def copy_onboarding_steps(source_profile: UserProfile, target_profile: UserProfile) -> None:
    if (
        _copy_native is not None
        and not router.routers
        and all(
            is_exact_runtime_type(user, UserProfile) and not user._state.adding
            for user in (source_profile, target_profile)
        )
        and not pre_init.has_listeners(OnboardingStep)
        and not post_init.has_listeners(OnboardingStep)
    ):
        database = router.db_for_write(OnboardingStep)
        connection = connections[database]
        if (
            connection.vendor == "postgresql"
            and source_profile._state.db == database
            and target_profile._state.db == database
        ):
            with transaction.atomic(using=database, savepoint=False), connection.cursor() as cursor:
                _copy_native(cursor, source_profile.id, target_profile.id)
            return

    source_steps = OnboardingStep.objects.filter(user=source_profile)
    OnboardingStep.objects.bulk_create(
        [
            OnboardingStep(
                user=target_profile,
                onboarding_step=step.onboarding_step,
                timestamp=step.timestamp,
            )
            for step in source_steps
        ]
    )

from django.db import transaction

from zerver.lib.event_types import OnboardingSteps, OnboardingStepsEvent
from zerver.lib.onboarding_steps import (
    get_next_onboarding_steps,
    render_native_onboarding_step_rows,
)
from zerver.models import OnboardingStep, UserProfile
from zerver.tornado.django_api import send_event_on_commit


@transaction.atomic(durable=True)
def do_mark_onboarding_step_as_read(user: UserProfile, onboarding_step: str) -> None:
    OnboardingStep.objects.get_or_create(user=user, onboarding_step=onboarding_step)
    steps = get_next_onboarding_steps(user)
    rows = render_native_onboarding_step_rows(steps)
    if rows is None:
        payload = [OnboardingSteps(type=step.type, name=step.name) for step in steps]
    else:
        payload = [OnboardingSteps(**row) for row in rows]
    event = OnboardingStepsEvent(onboarding_steps=payload)
    send_event_on_commit(user.realm, event, [user.id])

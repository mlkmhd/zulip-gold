from django.db import transaction

from zerver.lib.event_types import OnboardingSteps, OnboardingStepsEvent
from zerver.lib.onboarding_steps import get_next_onboarding_step_rows
from zerver.models import OnboardingStep, UserProfile
from zerver.tornado.django_api import send_event_on_commit


@transaction.atomic(durable=True)
def do_mark_onboarding_step_as_read(user: UserProfile, onboarding_step: str) -> None:
    OnboardingStep.objects.get_or_create(user=user, onboarding_step=onboarding_step)
    payload = [OnboardingSteps(**row) for row in get_next_onboarding_step_rows(user)]
    event = OnboardingStepsEvent(onboarding_steps=payload)
    send_event_on_commit(user.realm, event, [user.id])

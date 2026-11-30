from typing import cast

from django.db import transaction
from django.utils.translation import gettext as _

from zerver.lib import native_dm_pin
from zerver.lib.exceptions import JsonableError
from zerver.lib.native_backend import load_native_contract
from zerver.models import Subscription, UserProfile
from zerver.models.recipients import get_direct_message_group
from zerver.tornado.django_api import send_event_on_commit

_dm_pin_event_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_DM_PIN_EVENT", "PREPARED_DM_PIN_EVENT_API"
)
_build_prepared_dm_pin_event = getattr(_dm_pin_event_backend, "build_prepared_dm_pin_event", None)


def _build_dm_pin_event(
    member_ids: set[int], own_id: int, pinned: bool
) -> dict[str, str | list[int] | bool]:
    native = _build_prepared_dm_pin_event
    if native is not None:
        event = native(member_ids, own_id, pinned)
        if event is not None:
            return cast(dict[str, str | list[int] | bool], event)
    return {
        "type": "direct_message_conversation",
        "user_ids": sorted(member_ids - {own_id}),
        "pinned": pinned,
    }


@transaction.atomic(savepoint=False)
def do_set_direct_message_group_pin(
    user_profile: UserProfile, other_user_ids: list[int], *, pinned: bool
) -> None:
    # Clients identify a conversation by its other participants ([] for a
    # self-conversation), so add the current user to get the full membership.
    member_ids = {user_profile.id, *other_user_ids}
    result = native_dm_pin.set_existing_pin(user_profile, member_ids, pinned)
    if result is None:
        result = _set_existing_pin_via_orm(user_profile, member_ids, pinned)
    if result == "missing_conversation":
        raise JsonableError(_("No such direct message conversation."))
    if result == "unchanged":
        return

    event = _build_dm_pin_event(member_ids, user_profile.id, pinned)
    send_event_on_commit(user_profile.realm, event, [user_profile.id])


def _set_existing_pin_via_orm(
    user_profile: UserProfile, member_ids: set[int], pinned: bool
) -> native_dm_pin.PinResult:
    direct_message_group = get_direct_message_group(sorted(member_ids))
    if direct_message_group is None or direct_message_group.recipient is None:
        return "missing_conversation"

    # The current user is always a member of a direct message group
    # keyed by a membership hash that includes them, so their
    # subscription row is guaranteed to exist.
    subscription = Subscription.objects.select_for_update(no_key=True).get(
        user_profile=user_profile,
        recipient=direct_message_group.recipient,
    )

    if subscription.pin_to_top == pinned:
        return "unchanged"

    subscription.pin_to_top = pinned
    subscription.save(update_fields=["pin_to_top"])
    return "changed"

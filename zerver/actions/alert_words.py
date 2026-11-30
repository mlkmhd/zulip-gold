from collections.abc import Iterable, Sequence
from typing import cast

from django.db import transaction

from zerver.lib.alert_words import add_user_alert_words, remove_user_alert_words
from zerver.lib.event_types import AlertWordsEvent
from zerver.lib.native_backend import load_native_contract
from zerver.models import UserProfile
from zerver.tornado.django_api import send_event_on_commit

_rust_alert_words_delivery = load_native_contract(
    "ZULIP_RUST_PREPARED_ALERT_WORD_DELIVERY", "PREPARED_ALERT_WORD_DELIVERY_API"
)
_build_prepared_alert_words_event = getattr(
    _rust_alert_words_delivery, "build_prepared_alert_words_event", None
)
_build_prepared_alert_words_payload = getattr(
    _rust_alert_words_delivery, "build_prepared_alert_words_payload", None
)


def alert_words_payload(words: list[str]) -> dict[str, list[str]]:
    native = _build_prepared_alert_words_payload
    if native is not None:
        return cast(dict[str, list[str]], native(words))
    return {"alert_words": words}


def _alert_words_event(words: Sequence[str]) -> AlertWordsEvent:
    native = _build_prepared_alert_words_event
    if native is not None:
        return cast(AlertWordsEvent, native(words, AlertWordsEvent))
    return AlertWordsEvent(alert_words=list(words))


def notify_alert_words(user_profile: UserProfile, words: Sequence[str]) -> None:
    event = _alert_words_event(words)
    send_event_on_commit(user_profile.realm, event, [user_profile.id])


@transaction.atomic(durable=True)
def do_add_alert_words(user_profile: UserProfile, alert_words: Iterable[str]) -> None:
    words = add_user_alert_words(user_profile, alert_words)
    notify_alert_words(user_profile, words)


@transaction.atomic(durable=True)
def do_remove_alert_words(user_profile: UserProfile, alert_words: Iterable[str]) -> None:
    words = remove_user_alert_words(user_profile, alert_words)
    notify_alert_words(user_profile, words)
